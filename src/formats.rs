//! 静态单体素材的格式适配器。不同源统一进入已验证的 GLB/ECS/ThreeRT 路径。
use crate::{
    fbx::{convert_mesh, document, pack},
    scene::Document,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{BufReader, Read},
    path::{Path, PathBuf},
};
const LIMIT: usize = 1 << 30;
fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    std::fs::File::open(path)
        .with_context(|| format!("无法读取 {}", path.display()))?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "资源超过内存预算");
    Ok(data)
}
fn relative(dir: &Path, name: &str) -> Result<PathBuf> {
    let path = Path::new(name);
    ensure!(
        path.components().all(|c| matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )) && !name.contains(':'),
        "只支持模型目录内的相对资源：{name}"
    );
    Ok(dir.join(path))
}
fn resource(dir: &Path, uri: &str, limit: usize) -> Result<Vec<u8>> {
    if let Some(data) = uri.strip_prefix("data:") {
        let (meta, payload) = data.split_once(',').context("无效的 data URI")?;
        ensure!(
            meta.ends_with(";base64") && payload.len() / 4 * 3 <= limit + 2,
            "仅支持预算内的 Base64 资源"
        );
        let bytes = STANDARD.decode(payload)?;
        ensure!(bytes.len() <= limit, "资源超出预算");
        return Ok(bytes);
    }
    read(
        &relative(
            dir,
            &percent_encoding::percent_decode_str(uri).decode_utf8()?,
        )?,
        limit,
    )
}
pub fn gltf(path: &Path) -> Result<Document> {
    let dir = path.parent().context("glTF 目录")?;
    let mut doc: Value = serde_json::from_slice(&read(path, LIMIT)?)?;
    let mut bin = Vec::new();
    let mut offsets = Vec::new();
    for b in doc["buffers"].as_array().context("缺少 buffers")? {
        bin.resize(bin.len().next_multiple_of(4), 0);
        let size = b["byteLength"].as_u64().context("缺少缓冲区长度")? as usize;
        let data = resource(
            dir,
            b["uri"].as_str().context("缺少缓冲区 URI")?,
            LIMIT - bin.len(),
        )?;
        ensure!(size <= data.len(), "glTF 缓冲区被截断");
        offsets.push((bin.len(), size));
        bin.extend_from_slice(&data[..size]);
    }
    let mut views = doc["bufferViews"]
        .take()
        .as_array()
        .context("缺少 bufferViews")?
        .clone();
    for view in &mut views {
        let (base, len) = *offsets
            .get(view["buffer"].as_u64().context("无效 buffer")? as usize)
            .context("buffer 索引越界")?;
        let offset = view["byteOffset"].as_u64().unwrap_or(0) as usize;
        let size = view["byteLength"].as_u64().context("缺少视图长度")? as usize;
        ensure!(offset <= len && size <= len - offset, "bufferView 越界");
        view["buffer"] = json!(0);
        view["byteOffset"] = json!(base + offset);
    }
    if let Some(images) = doc.get_mut("images").and_then(Value::as_array_mut) {
        for img in images {
            let Some(uri) = img.get("uri").and_then(Value::as_str) else {
                continue;
            };
            bin.resize(bin.len().next_multiple_of(4), 0);
            let data = resource(dir, uri, LIMIT - bin.len())?;
            let mime = match image::guess_format(&data)? {
                image::ImageFormat::Png => "image/png",
                image::ImageFormat::Jpeg => "image/jpeg",
                _ => bail!("glTF 贴图仅支持 PNG 和 JPEG"),
            };
            img.as_object_mut().context("无效 image")?.remove("uri");
            img["mimeType"] = json!(mime);
            img["bufferView"] = json!(views.len());
            views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":data.len()}));
            bin.extend(data);
        }
    }
    doc["bufferViews"] = Value::Array(views);
    doc["buffers"] = json!([{"byteLength":bin.len()}]);
    document(pack(doc, bin)?)
}
pub fn obj(path: &Path) -> Result<Document> {
    let dir = path.parent().context("OBJ 目录")?;
    let data = read(path, LIMIT)?;
    let rel = data
        .split(|&b| b == b'\n')
        .filter_map(|l| std::str::from_utf8(l).ok())
        .find_map(|l| l.trim_start().strip_prefix("mtllib "))
        .map(|s| s.trim().trim_matches('"'));
    let material = if let Some(name) = rel {
        relative(dir, name)?
    } else {
        path.with_extension("mtl")
    };
    let mtl = if material.try_exists()? {
        read(&material, 32 << 20)?
    } else {
        vec![]
    };
    let glb = convert_mesh(&data, material.parent().unwrap_or(dir), Some(mtl))?;
    document(glb)
}
// 无材质网格只携带位置与索引，法线交给已有渲染器处理。
fn mesh(vertices: Vec<[f32; 3]>, indices: Vec<u32>) -> Result<Document> {
    ensure!(
        !vertices.is_empty() && !indices.is_empty(),
        "没有三角面；暂不支持纯点云"
    );
    ensure!(
        vertices.len() <= 12_000_000 && indices.len() <= 48_000_000,
        "超过网格预算"
    );
    let mut lo = glam::Vec3::splat(f32::INFINITY);
    let mut hi = -lo;
    for &p in &vertices {
        let v = glam::Vec3::from(p);
        ensure!(v.is_finite(), "顶点坐标无效");
        lo = lo.min(v);
        hi = hi.max(v);
    }
    let mut bin = bytemuck::cast_slice(&vertices).to_vec();
    let offset = bin.len();
    bin.extend_from_slice(bytemuck::cast_slice(&indices));
    let doc = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],"buffers":[{"byteLength":bin.len()}],"bufferViews":[{"buffer":0,"byteLength":offset},{"buffer":0,"byteOffset":offset,"byteLength":bin.len()-offset}],"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":vertices.len(),"min":lo.to_array(),"max":hi.to_array()},{"bufferView":1,"componentType":5125,"type":"SCALAR","count":indices.len()}]});
    document(pack(doc, bin)?)
}
pub fn stl(path: &Path) -> Result<Document> {
    let file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.len() <= LIMIT as u64, "STL 文件过大");
    let raw = stl_io::read_stl(&mut BufReader::new(file))?;
    mesh(
        raw.vertices.iter().map(|v| [v[0], v[1], v[2]]).collect(),
        raw.faces
            .iter()
            .flat_map(|face| face.vertices.map(|i| i as u32))
            .collect(),
    )
}
pub fn ply(path: &Path) -> Result<Document> {
    use ply_rs::{
        parser::Parser,
        ply::{DefaultElement, Property as P},
    };
    let parser = Parser::<DefaultElement>::new();
    let mut reader = BufReader::new(std::fs::File::open(path)?.take(LIMIT as u64));
    let header = parser.read_header(&mut reader)?;
    ensure!(
        header.elements.contains_key("face"),
        "当前 PLY 仅支持多边形网格，不支持点云"
    );
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (name, def) in &header.elements {
        ensure!(def.count <= 12_000_000, "PLY 元素过多");
        let rows = parser.read_payload_for_element(&mut reader, def, &header)?;
        for row in rows {
            match name.as_str() {
                "vertex" => {
                    let value = |k: &str| -> Result<f32> {
                        match row.get(k) {
                            Some(P::Float(x)) => Ok(*x),
                            Some(P::Double(x)) => Ok(*x as f32),
                            Some(P::Int(x)) => Ok(*x as f32),
                            _ => bail!("无效 PLY 坐标 {k}"),
                        }
                    };
                    vertices.push([value("x")?, value("y")?, value("z")?]);
                }
                "face" => {
                    let list = match row
                        .get("vertex_indices")
                        .or_else(|| row.get("vertex_index"))
                    {
                        Some(P::ListInt(x)) => x.iter().map(|&i| i as u32).collect::<Vec<_>>(),
                        Some(P::ListUInt(x)) => x.clone(),
                        Some(P::ListUShort(x)) => x.iter().map(|&i| u32::from(i)).collect(),
                        _ => bail!("无效 PLY 面索引"),
                    };
                    ensure!(
                        indices.len() + list.len().saturating_sub(2) * 3 <= 48_000_000,
                        "PLY 索引过多"
                    );
                    for i in 2..list.len() {
                        indices.extend([list[0], list[i - 1], list[i]]);
                    }
                }
                _ => {}
            }
        }
    }
    mesh(vertices, indices)
}
