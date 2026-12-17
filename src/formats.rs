//! 静态单体素材的格式适配器。不同源统一进入已验证的 GLB/ECS/ThreeRT 路径。
use crate::{
    fbx::{convert_mesh, pack},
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
pub(crate) fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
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
pub(crate) fn open_scene(
    path: &Path,
    textures: &crate::texture_plugins::Snapshot<'_>,
) -> Result<Document> {
    open_progressive(path, textures, None)
}
pub(crate) fn open_progressive(
    path: &Path,
    textures: &crate::texture_plugins::Snapshot<'_>,
    bounds: Option<&(dyn Fn(glam::Vec3) + Sync)>,
) -> Result<Document> {
    let dir = path.parent().context("glTF 目录")?;
    let bytes = read(path, LIMIT)?;
    parse_progressive(&bytes, Some(dir), textures, bounds)
}

/// 无路径入口也走完整的纹理选择和规范化，只允许容器或 data URI 自带的数据。
pub(crate) fn parse_scene(
    bytes: &[u8],
    dir: Option<&Path>,
    plugins: &crate::texture_plugins::Snapshot<'_>,
) -> Result<Document> {
    parse_progressive(bytes, dir, plugins, None)
}

/// 复用已经解析和校验的 glTF 元数据。在读取外部纹理和解码图片之前报告尺寸，
/// 不重读文件，不遍历顶点。局部盒旋转后可能偏大，最终放置只信精确快照。
fn declared_size(gltf: &gltf::Gltf) -> Option<glam::Vec3> {
    use glam::{Mat4, Vec3};
    let scene = gltf.default_scene().or_else(|| gltf.scenes().next())?;
    let mut stack: Vec<_> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = -lo;
    while let Some((node, parent)) = stack.pop() {
        if !seen.insert(node.index()) || seen.len() > 500_000 {
            return None;
        }
        let m = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        if let Some(mesh) = node.mesh() {
            for prim in mesh.primitives() {
                let b = prim.bounding_box();
                let min = Vec3::from(b.min);
                let max = Vec3::from(b.max);
                let centre = m.transform_point3((min + max) * 0.5);
                let r = (max - min) * 0.5;
                let extent = m.x_axis.truncate().abs() * r.x
                    + m.y_axis.truncate().abs() * r.y
                    + m.z_axis.truncate().abs() * r.z;
                lo = lo.min(centre - extent);
                hi = hi.max(centre + extent);
            }
        }
        stack.extend(node.children().map(|n| (n, m)));
    }
    let size = hi - lo;
    (size.is_finite() && size.min_element() >= 0. && size.max_element() > 0.).then_some(size)
}

fn parse_progressive(
    bytes: &[u8],
    dir: Option<&Path>,
    plugins: &crate::texture_plugins::Snapshot<'_>,
    bounds: Option<&(dyn Fn(glam::Vec3) + Sync)>,
) -> Result<Document> {
    use rayon::prelude::*;
    use std::{borrow::Cow, collections::HashMap};
    ensure!(bytes.len() <= LIMIT, "输入文件超过 1 GiB");
    let fetch = |uri: &str, limit| -> Result<Vec<u8>> {
        ensure!(
            dir.is_some() || uri.starts_with("data:"),
            "内存模型不能访问外部资源"
        );
        resource(dir.unwrap_or_else(|| Path::new("")), uri, limit)
    };
    let container = if bytes.starts_with(b"glTF") {
        Some(gltf::binary::Glb::from_slice(bytes)?)
    } else {
        None
    };
    let header = container.as_ref().map_or(bytes, |g| g.json.as_ref());
    let mut doc: Value = serde_json::from_slice(header)?;
    let mut bin = Vec::new();
    let mut offsets = Vec::new();
    for (i, b) in doc["buffers"]
        .as_array()
        .context("缺少 buffers")?
        .iter()
        .enumerate()
    {
        bin.resize(bin.len().next_multiple_of(4), 0);
        let size = usize::try_from(b["byteLength"].as_u64().context("缺少缓冲区长度")?)?;
        ensure!(size <= LIMIT.saturating_sub(bin.len()), "缓冲区过大");
        let data: Cow<'_, [u8]> = if let Some(uri) = b["uri"].as_str() {
            Cow::Owned(fetch(uri, LIMIT - bin.len())?)
        } else {
            ensure!(i == 0, "内嵌二进制块必须是第一个缓冲区");
            Cow::Borrowed(
                container
                    .as_ref()
                    .and_then(|g| g.bin.as_deref())
                    .context("缺少二进制块")?,
            )
        };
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

    // 扩展只参与容器选源。先选后读，选中的扩展无需备用图片存在。
    let known = |name: &str| plugins.known_extension(name);
    for name in ["extensionsRequired", "extensionsUsed"] {
        if let Some(list) = doc.get_mut(name).and_then(Value::as_array_mut) {
            if name == "extensionsRequired" {
                for ext in list.iter().filter_map(Value::as_str).filter(|n| known(n)) {
                    ensure!(
                        plugins.supports(ext),
                        "必需插件 {ext} 已禁用，请在导入插件中启用"
                    );
                }
            }
            list.retain(|n| !n.as_str().is_some_and(known));
        }
    }
    let source = doc
        .as_object_mut()
        .context("glTF 根节点无效")?
        .remove("images")
        .unwrap_or_else(|| json!([]));
    let images = source.as_array().context("无效图像表")?;
    let mut ids = HashMap::new();
    let mut selected = Vec::new();
    if let Some(textures) = doc.get_mut("textures") {
        for tex in textures.as_array_mut().context("无效纹理表")? {
            let extension = plugins.select(tex)?;
            let entry = extension.map_or(&*tex, |ext| &tex["extensions"][ext]);
            let idx = usize::try_from(
                entry["source"]
                    .as_u64()
                    .context("没有可用的纹理源，请检查纹理插件")?,
            )?;
            let image = images.get(idx).context("纹理源越界")?;
            // 按实际字节来源去重。采样器、UV 和色彩语义仍属于各个材质槽。
            let location = match (image["uri"].as_str(), image["bufferView"].as_u64()) {
                (Some(uri), None) => Source::Uri(uri),
                (None, Some(slot)) => {
                    let v = views.get(usize::try_from(slot)?).context("图像视图越界")?;
                    Source::Range(
                        v["byteOffset"].as_u64().unwrap_or(0) as usize,
                        v["byteLength"].as_u64().context("图片缺少长度")? as usize,
                    )
                }
                _ => bail!("纹理必须且只能引用 URI 或 bufferView"),
            };
            // 同一个图像也可被普通槽和扩展槽同时引用，只解码一次。
            let id = *ids.entry(location).or_insert_with(|| {
                selected.push((location, None));
                selected.len() - 1
            });
            if let Some(name) = extension {
                let constraint = &mut selected[id].1;
                ensure!(
                    constraint.is_none_or(|other| other == name),
                    "同一图像声明了不同的纹理扩展"
                );
                *constraint = Some(name);
            }
            tex["source"] = json!(id);
            if let Some(ext) = tex.get_mut("extensions").and_then(Value::as_object_mut) {
                ext.retain(|name, _| !known(name));
            }
        }
    }
    // glTF 保留逻辑槽号。图像内容只经同序的规范资源表传递，渲染后端不追踪源文件。
    if !selected.is_empty() {
        doc["images"] = Value::Array(
            (0..selected.len())
                .map(|i| json!({"uri":format!("resolved-{i}")}))
                .collect(),
        );
    }
    doc["buffers"] = json!([{"byteLength":bin.len()}]);
    doc["bufferViews"] = Value::Array(views);
    let mut scene = gltf::Gltf::from_slice(&serde_json::to_vec(&doc)?)?;
    if let Some(report) = bounds
        && let Some(size) = declared_size(&scene)
    {
        report(size);
    }
    let textures = selected
        .par_iter()
        .enumerate()
        .map(|(index, &(location, ext))| -> Result<_> {
            let bytes: Cow<'_, [u8]> = match location {
                Source::Uri(uri) => Cow::Owned(fetch(uri, LIMIT)?),
                Source::Range(offset, len) => Cow::Borrowed(&bin[offset..offset + len]),
            };
            plugins
                .resolve(ext, &bytes)
                .with_context(|| format!("导入图像 {index}"))
        })
        .collect::<Result<Vec<_>>>()?;
    scene.blob = Some(bin);
    Document::from_gltf(scene, textures)
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
enum Source<'a> {
    Uri(&'a str),
    Range(usize, usize),
}
pub fn obj(path: &Path, textures: &crate::texture_plugins::Snapshot<'_>) -> Result<Document> {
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
    parse_scene(&glb, None, textures)
}
// 无材质网格只携带位置与索引，法线交给已有渲染器处理。
fn mesh(
    vertices: Vec<[f32; 3]>,
    indices: Vec<u32>,
    textures: &crate::texture_plugins::Snapshot<'_>,
) -> Result<Document> {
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
    parse_scene(&pack(doc, bin)?, None, textures)
}
pub fn stl(path: &Path, textures: &crate::texture_plugins::Snapshot<'_>) -> Result<Document> {
    let file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.len() <= LIMIT as u64, "STL 文件过大");
    let raw = stl_io::read_stl(&mut BufReader::new(file))?;
    mesh(
        raw.vertices.iter().map(|v| [v[0], v[1], v[2]]).collect(),
        raw.faces
            .iter()
            .flat_map(|face| face.vertices.map(|i| i as u32))
            .collect(),
        textures,
    )
}
pub fn ply(path: &Path, textures: &crate::texture_plugins::Snapshot<'_>) -> Result<Document> {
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
    mesh(vertices, indices, textures)
}
