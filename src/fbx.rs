//! 静态 FBX 适配。将网格按材质分组，生成一份供 ECS 和 ThreeRT 共用的 GLB。
//! ufbx 不主动读取外部文件，贴图按模型目录解析，绝不依赖导出机器的盘符。
use crate::scene::Document;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Write},
    path::Path,
    sync::Arc,
};
const LIMIT: usize = 1 << 30;
#[derive(Default)]
struct Asset {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    images: Vec<Value>,
    textures: Vec<Value>,
    materials: Vec<Value>,
    image_ids: HashMap<u32, Option<usize>>,
    material_ids: HashMap<u32, usize>,
    primitives: Vec<Value>,
}
fn pad(data: &mut Vec<u8>, byte: u8) {
    data.resize(data.len().next_multiple_of(4), byte);
}
impl Asset {
    fn view(&mut self, bytes: &[u8]) -> Result<usize> {
        pad(&mut self.bin, 0);
        let offset = self.bin.len();
        ensure!(offset + bytes.len() <= LIMIT, "FBX 展开后超过 1 GiB");
        self.views
            .push(json!({"buffer":0,"byteOffset":offset,"byteLength":bytes.len()}));
        self.bin.extend_from_slice(bytes);
        Ok(self.views.len() - 1)
    }
    fn attribute<T: bytemuck::Pod>(
        &mut self,
        values: &[T],
        kind: &str,
        component: u32,
    ) -> Result<usize> {
        let view = self.view(bytemuck::cast_slice(values))?;
        self.accessors.push(
            json!({"bufferView":view,"componentType":component,"count":values.len(),"type":kind}),
        );
        Ok(self.accessors.len() - 1)
    }
    fn texture(&mut self, dir: &Path, map: &ufbx::MaterialMap) -> Result<Option<usize>> {
        let Some(tex) = map.texture.as_ref() else {
            return Ok(None);
        };
        let key = tex.element.typed_id;
        if let Some(id) = self.image_ids.get(&key) {
            return Ok(*id);
        }
        let mut external = Vec::new();
        let data: &[u8] = if !tex.content.is_empty() {
            &tex.content
        } else {
            let rel = if tex.relative_filename.is_empty() {
                tex.filename.as_ref()
            } else {
                tex.relative_filename.as_ref()
            };
            let relative = Path::new(rel);
            let Some(name) = relative.file_name() else {
                return Ok(None);
            };
            let mut candidates = vec![dir.join(name)];
            if relative.components().all(|c| {
                matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            }) {
                candidates.insert(0, dir.join(relative));
            }
            for p in candidates {
                let file = match std::fs::File::open(&p) {
                    Ok(f) => f,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                };
                file.take((128 << 20) + 1).read_to_end(&mut external)?;
                ensure!(external.len() <= 128 << 20, "外部纹理超过 128 MiB");
                break;
            }
            &external
        };
        let mime = match image::guess_format(data) {
            Ok(image::ImageFormat::Png) => "image/png",
            Ok(image::ImageFormat::Jpeg) => "image/jpeg",
            _ => {
                self.image_ids.insert(key, None);
                return Ok(None);
            }
        };
        let view = self.view(data)?;
        let id = self.images.len();
        self.images.push(json!({"bufferView":view,"mimeType":mime}));
        self.textures.push(json!({"source":id}));
        self.image_ids.insert(key, Some(id));
        Ok(Some(id))
    }
    fn material(&mut self, dir: &Path, m: &ufbx::Material) -> Result<usize> {
        let key = m.element.typed_id;
        if let Some(id) = self.material_ids.get(&key) {
            return Ok(*id);
        }
        let color = &m.pbr.base_color;
        let v = color.value_vec4;
        let rgb = if color.has_value {
            [v.x, v.y, v.z].map(|x| x.clamp(0., 1.))
        } else {
            [1.; 3]
        };
        let scalar = |p: &ufbx::MaterialMap, default: f64| {
            if p.has_value {
                p.value_vec4.x.clamp(0., 1.)
            } else {
                default
            }
        };
        let mut pbr = json!({"baseColorFactor":[rgb[0],rgb[1],rgb[2],1.0],"metallicFactor":scalar(&m.pbr.metalness,0.),"roughnessFactor":scalar(&m.pbr.roughness,0.7)});
        let map = if color.texture.is_some() {
            color
        } else {
            &m.fbx.diffuse_color
        };
        if let Some(id) = self.texture(dir, map)? {
            pbr["baseColorTexture"] = json!({"index":id});
        }
        let mut mat = json!({"pbrMetallicRoughness":pbr,"doubleSided":true});
        if let Some(id) = self.texture(dir, &m.pbr.normal_map)? {
            mat["normalTexture"] = json!({"index":id});
        }
        let id = self.materials.len();
        self.materials.push(mat);
        self.material_ids.insert(key, id);
        Ok(id)
    }
    fn finish(self) -> Result<Vec<u8>> {
        ensure!(!self.primitives.is_empty(), "模型中没有可显示的静态网格");
        let mut doc = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"primitives":self.primitives}],"accessors":self.accessors,"buffers":[{"byteLength":self.bin.len()}],"bufferViews":self.views});
        if !self.images.is_empty() {
            doc["images"] = Value::Array(self.images);
            doc["textures"] = Value::Array(self.textures);
        }
        if !self.materials.is_empty() {
            doc["materials"] = Value::Array(self.materials);
        }
        pack(doc, self.bin)
    }
}
pub(crate) fn pack(doc: Value, mut bin: Vec<u8>) -> Result<Vec<u8>> {
    let mut header = serde_json::to_vec(&doc)?;
    pad(&mut header, b' ');
    pad(&mut bin, 0);
    let len = 28 + header.len() + bin.len();
    ensure!(len <= LIMIT, "模型渲染资产超出预算");
    let mut out = Vec::with_capacity(len);
    for n in [0x46546c67, 2, len as u32, header.len() as u32, 0x4e4f534a] {
        out.extend(n.to_le_bytes());
    }
    out.extend(header);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(*b"BIN\0");
    out.append(&mut bin);
    Ok(out)
}

pub(crate) fn convert(bytes: &[u8], dir: &Path) -> Result<Vec<u8>> {
    convert_mesh(bytes, dir, None)
}
pub(crate) fn convert_mesh(bytes: &[u8], dir: &Path, obj_mtl: Option<Vec<u8>>) -> Result<Vec<u8>> {
    let mut opts = ufbx::LoadOpts {
        file_format: if obj_mtl.is_some() {
            ufbx::FileFormat::Obj
        } else {
            ufbx::FileFormat::Fbx
        },
        obj_mtl_data: obj_mtl.map(Into::into).unwrap_or_default(),
        obj_unit_meters: 1.,
        obj_axes: ufbx::axes_right_handed_y_up(),
        generate_missing_normals: true,
        ignore_animation: true,
        load_external_files: false,
        target_axes: ufbx::axes_right_handed_y_up(),
        target_unit_meters: 1.,
        node_depth_limit: 512,
        ..Default::default()
    };
    opts.temp_allocator.memory_limit = LIMIT;
    opts.result_allocator.memory_limit = 2 * LIMIT;
    let scene =
        ufbx::load_memory(bytes, opts).map_err(|e| anyhow::anyhow!("模型解析失败：{e:?}"))?;
    let mut out = Asset::default();
    let mut total = 0usize;
    let mut scratch = Vec::new();
    for node in &scene.nodes {
        let Some(mesh) = &node.mesh else { continue };
        let matrix = &node.geometry_to_world;
        let normal = ufbx::matrix_for_normals(matrix);
        let flip = ufbx::matrix_determinant(matrix) < 0.;
        let mut groups = BTreeMap::<u32, Vec<u32>>::new();
        for (i, face) in mesh.faces.iter().enumerate() {
            if face.num_indices < 3 {
                continue;
            }
            total += (face.num_indices as usize - 2) * 3;
            ensure!(total <= 48_000_000, "FBX 三角形超出预算");
            scratch.resize((face.num_indices as usize - 2) * 3, 0);
            let count = ufbx::triangulate_face(&mut scratch, mesh, *face) as usize;
            let group = groups
                .entry(mesh.face_material.get(i).copied().unwrap_or(0))
                .or_default();
            for tri in scratch[..count * 3].as_chunks::<3>().0 {
                let mut t = *tri;
                if flip {
                    t.swap(1, 2);
                }
                group.extend(t);
            }
        }
        for (slot, mut indices) in groups {
            if indices.is_empty() {
                continue;
            }
            let mut pos = Vec::new();
            let mut normals = Vec::new();
            let mut uv = Vec::new();
            let mut corners = HashMap::new();
            let mut lo = glam::Vec3::splat(f32::INFINITY);
            let mut hi = -lo;
            // 角点而非位置索引决定顶点，保留 UV 接缝与硬边。
            for index in &mut indices {
                let i = *index as usize;
                *index = *corners.entry(i).or_insert_with(|| {
                    let p = ufbx::transform_position(matrix, mesh.vertex_position[i]);
                    let p = glam::vec3(p.x as f32, p.y as f32, p.z as f32);
                    lo = lo.min(p);
                    hi = hi.max(p);
                    pos.push(p.to_array());
                    let n = ufbx::transform_direction(&normal, mesh.vertex_normal[i]);
                    normals.push(
                        glam::vec3(n.x as f32, n.y as f32, n.z as f32)
                            .normalize_or_zero()
                            .to_array(),
                    );
                    if mesh.vertex_uv.exists {
                        let t = mesh.vertex_uv[i];
                        uv.push([t.x as f32, 1. - t.y as f32]);
                    }
                    (pos.len() - 1) as u32
                });
            }
            let p = out.attribute(&pos, "VEC3", 5126)?;
            out.accessors[p]["min"] = json!(lo.to_array());
            out.accessors[p]["max"] = json!(hi.to_array());
            let n = out.attribute(&normals, "VEC3", 5126)?;
            let ix = out.attribute(&indices, "SCALAR", 5125)?;
            let mut primitive = json!({"attributes":{"POSITION":p,"NORMAL":n},"indices":ix});
            if !uv.is_empty() {
                primitive["attributes"]["TEXCOORD_0"] = json!(out.attribute(&uv, "VEC2", 5126)?);
            }
            if let Some(mat) = node
                .materials
                .get(slot as usize)
                .or_else(|| mesh.materials.get(slot as usize))
            {
                primitive["material"] = json!(out.material(dir, mat)?);
            }
            out.primitives.push(primitive);
        }
    }
    out.finish()
}
pub fn open(path: &Path) -> Result<Document> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "FBX 超过 1 GiB");
    let glb = convert(&bytes, path.parent().context("FBX 目录")?)?;
    drop(bytes);
    document(glb)
}
pub(crate) fn document(glb: Vec<u8>) -> Result<Document> {
    let mut doc = Document::parse(&glb)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("rayweft-").suffix(".glb");
    // 部分便携部署限制系统临时目录；仅在权限受限时改用程序目录。
    let mut temp = match builder.tempfile() {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            let exe = std::env::current_exe()?;
            builder
                .tempfile_in(exe.parent().context("程序目录")?)
                .context("系统临时目录和便携目录均不可写")?
        }
        Err(e) => return Err(e.into()),
    };
    temp.write_all(&glb)?;
    doc.render_asset = Some(Arc::new(crate::scene::RenderAsset::File(
        temp.into_temp_path(),
    )));
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{Fbx, Glb, Importers};
    #[test]
    fn format_dispatch() {
        let mut plugins = Importers::default();
        plugins.register(Glb).unwrap();
        plugins.register(Fbx).unwrap();
        assert!(plugins.register(Glb).is_err());
        assert!(plugins.open(Path::new("invalid.xyz")).is_err());
        assert_eq!(plugins.extensions().collect::<Vec<_>>(), ["glb", "fbx"]);
    }
    #[test]
    fn ascii_quad() {
        let bytes = br#"; FBX 7.4.0 project file
FBXHeaderExtension: {
    FBXVersion: 7400
}
Objects: {
    Geometry: 1, "Geometry::Quad", "Mesh" {
        Vertices: *12 { a: 0,0,0,100,0,0,100,100,0,0,100,0 }
        PolygonVertexIndex: *4 { a: 0,1,2,-4 }
    }
    Model: 2, "Model::Quad", "Mesh" {
        Version: 232
    }
}
Connections: {
    C: "OO",1,2
    C: "OO",2,0
}
"#;
        let glb = convert(bytes, Path::new(".")).unwrap();
        let raster = Document::parse(&glb).unwrap().extract().unwrap();
        assert_eq!(raster.indices.len(), 6);
        assert!(((raster.max - raster.min).length() - std::f32::consts::SQRT_2).abs() < 0.001);
    }
}
