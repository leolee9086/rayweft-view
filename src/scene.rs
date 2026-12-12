//! A document owns one ECS world. Decoded primitives are shared across instances.
use crate::preview::Vertex;
use anyhow::{Context, Result, bail, ensure};
use bevy_ecs::prelude::{Component, Entity, World};
use glam::{Mat4, Vec3};
use gltf::{Gltf, buffer::Source, mesh::Mode};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::Path,
    sync::Arc,
};

const MAX_FILE: u64 = 1024 * 1024 * 1024;
const MAX_VERTICES: usize = 12_000_000;
const MAX_INDICES: usize = 48_000_000;

#[derive(Component)]
pub struct Node {
    pub source_index: usize,
    pub parent: Option<Entity>,
    pub local: Mat4,
    pub global: Mat4,
}
#[derive(Component, Clone)]
pub struct Geometry(pub Arc<[Primitive]>);

pub struct Primitive {
    pub uv: Vec<[f32; 2]>,
    pub image: Option<usize>,
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub color: [f32; 4],
    pub material: Option<usize>,
}
pub enum RenderAsset {
    File(tempfile::TempPath),
    SketchUp(tempfile::TempDir),
}
impl RenderAsset {
    pub fn to_path_buf(&self) -> std::path::PathBuf {
        match self {
            Self::File(path) => path.to_path_buf(),
            Self::SketchUp(dir) => dir.path().join("scene.glb"),
        }
    }
}
pub struct Document {
    /// 非原生格式的临时渲染资产。后台任务也持有引用，防止切换模型时提前删除。
    pub render_asset: Option<Arc<RenderAsset>>,
    pub images: HashMap<usize, Vec<u8>>,
    pub world: World,
}
pub struct RasterData {
    pub batches: Vec<(std::ops::Range<u32>, Option<usize>)>,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub min: Vec3,
    pub max: Vec3,
}

impl Document {
    pub fn open(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .with_context(|| format!("open {}", path.display()))?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_FILE,
            "GLB exceeds 1 GiB input limit"
        );
        Self::parse(&bytes)
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.starts_with(b"glTF"), "expected a binary GLB");
        let gltf = Gltf::from_slice(bytes).context("invalid GLB")?;
        Self::from_gltf(gltf, false)
    }
    // 读取原生桥生成的本地场景。跳过通用 GLB 输入字节阈值，不再整份复制 BIN。
    pub(crate) fn from_sketchup(dir: tempfile::TempDir) -> Result<Self> {
        let asset = Arc::new(RenderAsset::SketchUp(dir));
        let gltf = Gltf::open(asset.to_path_buf()).context("无效的 SketchUp 中间场景")?;
        let mut doc = Self::from_gltf(gltf, true)?;
        doc.render_asset = Some(asset);
        Ok(doc)
    }
    fn from_gltf(gltf: Gltf, generated: bool) -> Result<Self> {
        let (max_vertices, max_indices) = if generated {
            (u32::MAX as usize, u32::MAX as usize)
        } else {
            (MAX_VERTICES, MAX_INDICES)
        };
        let bin = gltf.blob.as_deref().context("missing GLB binary chunk")?;
        for ext in gltf.extensions_required() {
            ensure!(
                matches!(
                    ext,
                    "KHR_materials_ior"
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
        // 仅读取图片尺寸。限制展开后的像素数量，避免后台一次解码过多大图。
        let mut pixels = 0u64;
        for image in gltf.images() {
            let gltf::image::Source::View { view, mime_type } = image.source() else {
                bail!("expected embedded PNG/JPEG images")
            };
            let format = match mime_type {
                "image/png" => image::ImageFormat::Png,
                "image/jpeg" => image::ImageFormat::Jpeg,
                _ => bail!("unsupported image type {mime_type}"),
            };
            let data = &bin[view.offset()..view.offset() + view.length()];
            let (width, height) =
                image::ImageReader::with_format(std::io::Cursor::new(data), format)
                    .into_dimensions()?;
            ensure!(
                (1..=16384).contains(&width) && (1..=16384).contains(&height),
                "image dimension outside 1..=16384"
            );
            pixels += u64::from(width) * u64::from(height);
            ensure!(
                generated || pixels <= 128 * 1024 * 1024,
                "embedded texture budget exceeded"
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
        let mut seen = HashSet::new();
        let mut images = HashMap::new();
        let mut resources = HashMap::<usize, Geometry>::new();
        let (mut vertex_count, mut index_count) = (0usize, 0usize);
        // 迭代遍历，限制实例展开后的总量；同一个 mesh 的多个节点只解码一次。
        while let Some((node, parent, base)) = stack.pop() {
            ensure!(
                seen.insert(node.index()),
                "duplicate or cyclic node {}",
                node.index()
            );
            ensure!(generated || seen.len() <= 500_000, "node budget exceeded");
            let local = Mat4::from_cols_array_2d(&node.transform().matrix());
            let global = base * local;
            ensure!(global.is_finite(), "non-finite node transform");
            let mut entity = world.spawn(Node {
                source_index: node.index(),
                parent,
                local,
                global,
            });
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
                            if let Some(info) =
                                material.pbr_metallic_roughness().base_color_texture()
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
                                    let src = info.texture().source();
                                    if let gltf::image::Source::View { view, .. } = src.source() {
                                        images.entry(src.index()).or_insert_with(|| {
                                            bin[view.offset()..view.offset() + view.length()]
                                                .to_vec()
                                        });
                                        image = Some(src.index());
                                    }
                                }
                            }
                            primitives.push(Primitive {
                                uv,
                                image,
                                positions,
                                indices,
                                color: material.pbr_metallic_roughness().base_color_factor(),
                                material: material.index(),
                            });
                        }
                        e.insert(Geometry(primitives.into()))
                    }
                };
                for p in geometry.0.iter() {
                    vertex_count += p.positions.len();
                    index_count += p.indices.len();
                }
                ensure!(
                    vertex_count <= max_vertices && index_count <= max_indices,
                    "instance budget exceeded"
                );
                entity.insert(geometry.clone());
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
    /// 仅加载或几何改变时执行。相机变化只需要更新预览 uniform。
    pub fn extract(&mut self) -> Result<RasterData> {
        let mut out = RasterData {
            batches: Vec::new(),
            vertices: vec![],
            indices: vec![],
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
        };
        let mut query = self.world.query::<(&Node, &Geometry)>();
        for (node, geometry) in query.iter(&self.world) {
            for p in geometry.0.iter() {
                let base = u32::try_from(out.vertices.len())?;
                let [r, g, b, _] = p.color;
                for (i, &position) in p.positions.iter().enumerate() {
                    let world = node.global.transform_point3(position.into());
                    ensure!(world.is_finite(), "invalid transformed vertex");
                    out.min = out.min.min(world);
                    out.max = out.max.max(world);
                    out.vertices.push(Vertex {
                        position: world.into(),
                        uv: p.uv.get(i).copied().unwrap_or_default(),
                        color: [r, g, b],
                    });
                }
                let start = out.indices.len() as u32;
                out.indices.extend(p.indices.iter().map(|&i| i + base));
                let end = out.indices.len() as u32;
                if let Some((range, id)) = out.batches.last_mut()
                    && *id == p.image
                {
                    range.end = end;
                } else {
                    out.batches.push((start..end, p.image));
                }
            }
        }
        ensure!(
            (out.max - out.min).length().is_finite() && out.max != out.min,
            "invalid scene bounds"
        );
        Ok(out)
    }
}
