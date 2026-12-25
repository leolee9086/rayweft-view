//! 静态 FBX 适配。节点保留局部坐标与层级，材质只划分网格内部的图元。
//! ECS 与 ThreeRT 从同一份内存 GLB 读取节点和实例，不另建一份扁平场景。
//! ufbx 不主动读取外部文件，贴图按模型目录解析，绝不依赖导出机器的盘符。
use crate::scene::Document;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    path::Path,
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
    roots: Vec<usize>,
    nodes: Vec<Value>,
    meshes: Vec<Value>,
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
        if data.is_empty() {
            self.image_ids.insert(key, None);
            return Ok(None);
        }
        // 内部容器仅传递字节范围，交给本次导入的纹理插件识别签名。
        let view = self.view(data)?;
        let id = self.images.len();
        self.images
            .push(json!({"bufferView":view,"mimeType":"application/octet-stream"}));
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
        if !m.element.name.is_empty() {
            mat["name"] = json!(m.element.name.as_ref());
        }
        let id = self.materials.len();
        self.materials.push(mat);
        self.material_ids.insert(key, id);
        Ok(id)
    }
    fn finish(self) -> Result<Vec<u8>> {
        ensure!(!self.meshes.is_empty(), "模型中没有可显示的静态网格");
        let mut doc = json!({
            "asset": {"version": "2.0"}, "scene": 0,
            "scenes": [{"nodes": self.roots}], "nodes": self.nodes, "meshes": self.meshes,
            "accessors": self.accessors, "buffers": [{"byteLength": self.bin.len()}],
            "bufferViews": self.views,
        });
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
        // 把单位换算放在几何与平移中，避免把厘米比例带进可编辑节点的缩放。
        // 特殊父级缩放由 ufbx 补偿，普通父子链可直接沿用场景的矩阵乘法。
        space_conversion: ufbx::SpaceConversion::ModifyGeometry,
        inherit_mode_handling: ufbx::InheritModeHandling::Compensate,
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
    let mut shared = HashMap::new();
    // ufbx 的隐式根不是文件中的模型。先为所有真节点分配行号，父子顺序、
    // 同名和空组都不用猜；顶层节点接收隐式根上残留的坐标系转换。
    let rows: HashMap<_, _> = scene
        .nodes
        .iter()
        .filter(|n| !n.is_root)
        .enumerate()
        .map(|(row, n)| (n.element.typed_id, row))
        .collect();
    ensure!(rows.len() <= 500_000, "模型节点超过预算");
    for node in &scene.nodes {
        if node.is_root {
            out.roots = node
                .children
                .iter()
                .map(|n| rows[&n.element.typed_id])
                .collect();
            continue;
        }
        let local = if node.parent.as_ref().is_some_and(|p| p.is_root) {
            &node.node_to_world
        } else {
            &node.node_to_parent
        };
        let matrix = columns(local).map(|x| x as f32);
        ensure!(matrix.iter().all(|v| v.is_finite()), "模型节点变换超出范围");
        let mut entry = json!({"name": node.element.name.as_ref(), "matrix": matrix});
        if !node.children.is_empty() {
            let ids: Vec<_> = node
                .children
                .iter()
                .map(|n| rows[&n.element.typed_id])
                .collect();
            entry["children"] = json!(ids);
        }
        if let Some(mesh) = &node.mesh
            && mesh.num_triangles > 0
        {
            // 同一份几何可以挂在多个节点下。只共享相同局部偏移与材质绑定，
            // 绝不把第一份实例的材质或世界坐标写进另一份。
            let key = (
                mesh.element.typed_id,
                columns(&node.geometry_to_node).map(f64::to_bits),
                node.materials
                    .iter()
                    .map(|m| m.element.typed_id)
                    .collect::<Vec<_>>(),
            );
            let id = match shared.entry(key) {
                std::collections::hash_map::Entry::Occupied(slot) => *slot.get(),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    let id = out.mesh(node, mesh, dir, &mut total, &mut scratch)?;
                    *slot.insert(id)
                }
            };
            if let Some(id) = id {
                entry["mesh"] = json!(id);
            }
        }
        out.nodes.push(entry);
    }
    out.finish()
}

// ufbx 的 3×4 仿射矩阵和 glTF 都按列排列。保留剪切、旋转和镜像。
fn columns(m: &ufbx::Matrix) -> [f64; 16] {
    [
        m.m00, m.m10, m.m20, 0., m.m01, m.m11, m.m21, 0., m.m02, m.m12, m.m22, 0., m.m03, m.m13,
        m.m23, 1.,
    ]
}

impl Asset {
    fn mesh(
        &mut self,
        node: &ufbx::Node,
        mesh: &ufbx::Mesh,
        dir: &Path,
        total: &mut usize,
        scratch: &mut Vec<u32>,
    ) -> Result<Option<usize>> {
        let mut primitives = Vec::new();
        // GeometricTranslation 等偏移只属于网格，不作用于节点下面的子模型。
        let matrix = &node.geometry_to_node;
        let normal = ufbx::matrix_for_normals(matrix);
        let flip = ufbx::matrix_determinant(matrix) < 0.;
        let mut groups = BTreeMap::<u32, Vec<u32>>::new();
        for (i, face) in mesh.faces.iter().enumerate() {
            if face.num_indices < 3 {
                continue;
            }
            *total += (face.num_indices as usize - 2) * 3;
            ensure!(*total <= 48_000_000, "FBX 三角形超出预算");
            scratch.resize((face.num_indices as usize - 2) * 3, 0);
            let count = ufbx::triangulate_face(scratch, mesh, *face) as usize;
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
            let p = self.attribute(&pos, "VEC3", 5126)?;
            self.accessors[p]["min"] = json!(lo.to_array());
            self.accessors[p]["max"] = json!(hi.to_array());
            let n = self.attribute(&normals, "VEC3", 5126)?;
            let ix = self.attribute(&indices, "SCALAR", 5125)?;
            let mut primitive = json!({"attributes":{"POSITION":p,"NORMAL":n},"indices":ix});
            if !uv.is_empty() {
                primitive["attributes"]["TEXCOORD_0"] = json!(self.attribute(&uv, "VEC2", 5126)?);
            }
            if let Some(mat) = node
                .materials
                .get(slot as usize)
                .or_else(|| mesh.materials.get(slot as usize))
            {
                primitive["material"] = json!(self.material(dir, mat)?);
            }
            primitives.push(primitive);
        }
        if primitives.is_empty() {
            return Ok(None);
        }
        let id = self.meshes.len();
        self.meshes.push(json!({"primitives":primitives}));
        Ok(Some(id))
    }
}
pub fn open(path: &Path, textures: &crate::texture_plugins::Snapshot<'_>) -> Result<Document> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "FBX 超过 1 GiB");
    let glb = convert(&bytes, path.parent().context("FBX 目录")?)?;
    drop(bytes);
    crate::formats::parse_scene(&glb, None, textures)
}

#[cfg(test)]
#[path = "../tests/unit/fbx.rs"]
mod tests;
