//! A document owns one ECS world. Decoded primitives are shared across instances.
pub use crate::extract::RasterData;
use anyhow::{Context, Result, bail, ensure};
use bevy_ecs::prelude::{Component, Entity, World};
use glam::Mat4;
use gltf::{Gltf, buffer::Source, mesh::Mode};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

const MAX_VERTICES: usize = 12_000_000;
const MAX_INDICES: usize = 48_000_000;

#[derive(Component)]
#[component(on_insert=crate::transforms::topology_changed,on_remove=crate::transforms::topology_changed)]
pub struct Node {
    pub source_index: usize,
    /// 运行中改父级请调用 Transforms::reparent；直接写字段会绕过层级版本。
    pub parent: Option<Entity>,
    pub local: Mat4,
    pub global: Mat4,
}
#[derive(Component, Clone)]
pub struct Geometry(pub Arc<[Primitive]>);

#[derive(Clone)]
pub struct Primitive {
    pub normals: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub image: Option<usize>,
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub color: [f32; 4],
    pub material: Option<usize>,
}
pub struct Document {
    /// 只有需要骨骼的模型保留整模注册。纹理始终在进入文档前完成规范化。
    pub render_asset: Option<Arc<threert_render::scene::HostModel>>,
    pub images: HashMap<usize, crate::texture::Texture>,
    pub world: World,
}

impl Document {
    pub fn open(path: &Path) -> Result<Self> {
        crate::formats::open_scene(
            path,
            &crate::texture_plugins::Catalog::discover().snapshot()?,
        )
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::parse_with(
            bytes,
            &crate::texture_plugins::Catalog::discover().snapshot()?,
        )
    }
    /// 内存导入可与文件、转换器共享同一插件快照。
    pub fn parse_with(
        bytes: &[u8],
        textures: &crate::texture_plugins::Snapshot<'_>,
    ) -> Result<Self> {
        ensure!(bytes.starts_with(b"glTF"), "expected a binary GLB");
        crate::formats::parse_scene(bytes, None, textures)
    }

    pub(crate) fn from_gltf(gltf: Gltf, textures: Vec<crate::texture::Texture>) -> Result<Self> {
        let mut result = Self::build(&gltf, &textures)?;
        let rigid = gltf.nodes().all(|n| n.skin().is_none());
        let data = (
            gltf.document,
            vec![gltf::buffer::Data(gltf.blob.context("缺少几何数据")?)],
            textures.into_iter().map(|t| t.pixels).collect(),
        );
        result.world.insert_resource(crate::materials::Originals::from_gltf(&data)?);
        if rigid {
            result
                .world
                .insert_resource(crate::mesh_library::Libraries::new(data));
        } else {
            result.render_asset = Some(Arc::new(
                threert_render::scene::HostModel::register_shared(data, false)?,
            ));
        }
        Ok(result)
    }

    fn build(gltf: &Gltf, textures: &[crate::texture::Texture]) -> Result<Self> {
        let (max_vertices, max_indices) = (MAX_VERTICES, MAX_INDICES);
        let bin = gltf.blob.as_deref().context("missing GLB binary chunk")?;
        for ext in gltf.extensions_required() {
            ensure!(
                matches!(
                    ext,
                    "KHR_materials_ior"
                        | "KHR_materials_pbrSpecularGlossiness"
                        | "KHR_materials_transmission"
                        | "KHR_materials_emissive_strength"
                        | "KHR_texture_transform"
                ),
                "unsupported required extension: {ext}"
            );
        }
        for buffer in gltf.buffers() {
            ensure!(
                matches!(buffer.source(), Source::Bin)
                    && buffer.index() == 0
                    && buffer.length() <= bin.len(),
                "expected a single embedded binary buffer"
            );
        }
        for view in gltf.views() {
            ensure!(
                view.offset()
                    .checked_add(view.length())
                    .is_some_and(|end| end <= view.buffer().length()),
                "buffer view exceeds embedded data"
            );
        }
        for accessor in gltf.accessors() {
            ensure!(
                accessor.sparse().is_none(),
                "sparse accessors are not yet supported"
            );
            let view = accessor.view().context("missing buffer view")?;
            let stride = view.stride().unwrap_or(accessor.size());
            let end = accessor
                .count()
                .checked_sub(1)
                .and_then(|n| n.checked_mul(stride))
                .and_then(|n| n.checked_add(accessor.offset()))
                .and_then(|n| n.checked_add(accessor.size()));
            ensure!(
                stride >= accessor.size() && end.is_some_and(|n| n <= view.length()),
                "invalid accessor range"
            );
        }
        let scene = gltf
            .default_scene()
            .or_else(|| gltf.scenes().next())
            .context("no scene")?;
        let mut stack: Vec<_> = scene.nodes().map(|n| (n, None, Mat4::IDENTITY)).collect();
        let mut world = World::new();
        // 每个刚性库保留自己的默认材质槽，哪怕当前只有一个文件。
        let default = gltf.materials().len();
        let mut names = gltf
            .materials()
            .filter_map(|m| Some((m.index()?, m.name()?.to_owned())))
            .collect::<HashMap<_, _>>();
        names.insert(default, "默认材质".into());
        world.insert_resource(crate::materials::Names(names));
        world.insert_resource(crate::append::MaterialCount(default + 1));
        let mut seen = HashSet::new();
        let mut images = HashMap::new();
        let mut resources = HashMap::<usize, Geometry>::new();
        let (mut vertex_count, mut index_count) = (0usize, 0usize);
        // 几何预算按共享网格计；每个节点仅持有实例与变换。
        while let Some((node, parent, base)) = stack.pop() {
            ensure!(
                seen.insert(node.index()),
                "duplicate or cyclic node {}",
                node.index()
            );
            ensure!(seen.len() <= 500_000, "node budget exceeded");
            let local = Mat4::from_cols_array_2d(&node.transform().matrix());
            let global = base * local;
            ensure!(global.is_finite(), "non-finite node transform");
            let mut entity = world.spawn(Node {
                source_index: node.index(),
                parent,
                local,
                global,
            });
            entity.insert(crate::native::Label(node.name().unwrap_or("").into()));
            if let Some(mesh) = node.mesh() {
                let geometry = match resources.entry(mesh.index()) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let mut primitives = Vec::new();
                        let (mut nv, mut ni) = (vertex_count, index_count);
                        for p in mesh.primitives() {
                            ensure!(
                                p.mode() == Mode::Triangles,
                                "only triangle lists are supported"
                            );
                            let count = p
                                .get(&gltf::Semantic::Positions)
                                .context("missing POSITION")?
                                .count();
                            nv = nv.saturating_add(count);
                            ni = ni.saturating_add(p.indices().map_or(count, |a| a.count()));
                            ensure!(
                                nv <= max_vertices && ni <= max_indices,
                                "geometry budget exceeded"
                            );
                            let reader = p.reader(|_| Some(bin));
                            let positions: Vec<_> = reader
                                .read_positions()
                                .context("invalid positions")?
                                .collect();
                            let indices: Vec<u32> = match reader.read_indices() {
                                Some(it) => it.into_u32().collect(),
                                None => (0..count as u32).collect(),
                            };
                            ensure!(
                                indices.len().is_multiple_of(3)
                                    && indices.iter().all(|&i| (i as usize) < positions.len()),
                                "invalid triangle indices"
                            );
                            let material = p.material();
                            let mut uv = Vec::new();
                            let mut image = None;
                            let sg = material.pbr_specular_glossiness();
                            if let Some(info) = sg
                                .as_ref()
                                .and_then(|s| s.diffuse_texture())
                                .or_else(|| material.pbr_metallic_roughness().base_color_texture())
                            {
                                let transform = info.texture_transform();
                                let channel = transform
                                    .as_ref()
                                    .and_then(|t| t.tex_coord())
                                    .unwrap_or(info.tex_coord());
                                if let Some(coords) = reader.read_tex_coords(channel) {
                                    uv = coords.into_f32().collect();
                                    ensure!(uv.len() == positions.len(), "UV count mismatch");
                                    if let Some(t) = transform {
                                        let (sin, cos) = t.rotation().sin_cos();
                                        let [sx, sy] = t.scale();
                                        let [x, y] = t.offset();
                                        for coord in &mut uv {
                                            let [u, v] = *coord;
                                            *coord = [
                                                x + u * sx * cos - v * sy * sin,
                                                y + u * sx * sin + v * sy * cos,
                                            ];
                                        }
                                    }
                                    let id = info.texture().source().index();
                                    let texture = textures.get(id).context("材质图像槽越界")?;
                                    images.entry(id).or_insert_with(|| texture.clone());
                                    image = Some(id);
                                }
                            }
                            if uv.is_empty()
                                && let Some(coords) = reader.read_tex_coords(0)
                            {
                                uv = coords.into_f32().collect();
                            }
                            let normals = reader
                                .read_normals()
                                .map(Iterator::collect)
                                .unwrap_or_default();
                            primitives.push(Primitive {
                                normals,
                                uv,
                                image,
                                positions,
                                indices,
                                color: sg.map(|s| s.diffuse_factor()).unwrap_or_else(|| {
                                    material.pbr_metallic_roughness().base_color_factor()
                                }),
                                material: Some(material.index().unwrap_or(default)),
                            });
                        }
                        (vertex_count, index_count) = (nv, ni);
                        e.insert(Geometry(primitives.into()))
                    }
                };
                entity.insert((
                    geometry.clone(),
                    crate::mesh_library::MeshRef {
                        library: 0,
                        mesh: mesh.index(),
                    },
                ));
            }
            stack.extend(
                node.children()
                    .map(|child| (child, Some(entity.id()), global)),
            );
        }
        if index_count == 0 {
            bail!("no drawable triangles in scene");
        }
        Ok(Self {
            world,
            images,
            render_asset: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shared_texture_views_do_not_exhaust_pixel_budget() -> Result<()> {
        // 同一份合法 PNG 可以被多个图像描述符引用，不能累加逻辑面积拒载。
        let mut bin =
            bytemuck::cast_slice::<f32, u8>(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]).to_vec();
        let offset = bin.len();
        let mut png = std::io::Cursor::new(Vec::new());
        image::GrayImage::new(1024, 1024).write_to(&mut png, image::ImageFormat::Png)?;
        bin.extend(png.into_inner());
        let images = vec![json!({"bufferView":1,"mimeType":"image/png"}); 129];
        let desc = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":bin.len()}],
            "bufferViews":[{"buffer":0,"byteLength":offset},{"buffer":0,"byteOffset":offset,"byteLength":bin.len()-offset}],
            "images":images,"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}]});
        Document::parse(&crate::fbx::pack(desc, bin)?)?;
        Ok(())
    }
}
