use super::*;
use sdf::AbstractData;
use serde_json::{Value as Json, json};
fn parse(ty: &str, v: &str) -> Result<Json> {
    Ok(match ty {
        "boolean" => json!(v.parse::<bool>()?),
        "float" => json!(v.parse::<f32>()?),
        _ => json!(
            v.split(',')
                .map(|x| x.trim().parse::<f32>())
                .collect::<Result<Vec<_>, _>>()?
        ),
    })
}
pub(in crate::archive) fn material(
    path: &Path,
    textures: &crate::texture_plugins::Snapshot<'_>,
) -> Result<Recipe> {
    match path
        .extension()
        .and_then(|x| x.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("usdz") => {
            let mut z = usdz::Archive::open(path)?;
            let d = z.read_root()?;
            material_asset(&*d, textures, |n| Ok(z.entry(n)?.to_vec()))
        }
        // 其余路径沿用 MaterialX 文本读取，保持旧调用方对 .mtlx 的既有行为。
        _ => material_mtlx(path, textures),
    }
}
fn material_mtlx(path: &Path, textures: &crate::texture_plugins::Snapshot<'_>) -> Result<Recipe> {
    let xml = fs::read_to_string(path)?;
    let doc = roxmltree::Document::parse(&xml)?;
    let root = doc.root_element();
    let named = |n: &str| root.children().find(|x| x.attribute("name") == Some(n));
    let shader = root
        .children()
        .find(|x| x.has_tag_name("open_pbr_surface"))
        .context("需要 OpenPBR 表面")?;
    let value = |node: Option<roxmltree::Node<'_, '_>>, key: &str| -> Result<Option<Json>> {
        let Some(p) = node.and_then(|n| n.children().find(|x| x.attribute("name") == Some(key)))
        else {
            return Ok(None);
        };
        p.attribute("value")
            .map(|v| parse(p.attribute("type").unwrap_or("float"), v))
            .transpose()
    };
    let mut s = serde_json::to_value(Settings {
        rough: 0.3,
        spec: 1.,
        ..Default::default()
    })?;
    for p in root.descendants().filter(|x| x.has_tag_name("property")) {
        if let Some(
            k @ ("double" | "cutoff" | "normal" | "ao" | "planar" | "height" | "height_map"
            | "height_refine"),
        ) = p.attribute("name")
        {
            s[k] = parse(
                p.attribute("type").context("缺少属性类型")?,
                p.attribute("value").context("缺少属性值")?,
            )?;
        }
    }
    for (k, n) in graph::PARAMS {
        if let Some(v) = value(Some(shader), n)? {
            s[k] = v;
        }
        if let Some(i) = graph::KEYS.iter().position(|x| *x == n)
            && let Some(v) = value(named(&format!("Weight{i}")), "in2")?
        {
            s[k] = v;
        }
    }
    let mut base = value(named("Weight0"), "in2")?
        .or(value(named("Occluded"), "in1")?)
        .or(value(Some(shader), "base_color")?)
        .unwrap_or(json!([1, 1, 1]));
    base.as_array_mut()
        .context("无效底色")?
        .push(value(Some(shader), "geometry_opacity")?.unwrap_or(json!(1)));
    s["base"] = base;
    if let Some(v) = value(named("Weight4"), "in2")?.or(value(Some(shader), "emission_color")?) {
        s["emission"] = v;
    }
    for (k, n, a) in [
        ("repeat", "Tiling", "in2"),
        ("offset", "Offset", "in2"),
        ("degrees", "Rotation", "amount"),
    ] {
        if let Some(v) = value(named(n), a)? {
            s[k] = v;
        }
    }
    let mut r = Recipe {
        settings: serde_json::from_value(s)?,
        ..Default::default()
    };
    crate::materials::validate(&r.settings)?;
    let mut images = HashMap::new();
    for (k, map) in r.maps.iter_mut().chain([&mut r.height_map]).enumerate() {
        if let Some(n) = named(&format!("Map{k}")) {
            let file = n
                .children()
                .find(|x| x.attribute("type") == Some("filename"))
                .and_then(|x| x.attribute("value"))
                .context("无贴图路径")?;
            let image = match images.entry(file) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(textures.resolve(None, &texture(path, file)?)?)
                }
            };
            *map = Some(image.pixels().clone());
        }
    }
    Ok(r)
}
fn recipe(d: &dyn AbstractData, p: &str) -> Result<(String, Recipe)> {
    let mut s = serde_json::to_value(Settings::default())?;
    for (k, v) in s.as_object_mut().unwrap() {
        *v = match attr(d, p, &format!("rayweft:{k}"))? {
            Some(Value::Double(x)) => json!(x),
            Some(Value::DoubleVec(x)) => json!(x),
            Some(Value::Bool(x)) => json!(x),
            // 旧版场景不带置换字段；其他必要参数仍严格检查。
            None if matches!(k.as_str(), "height" | "height_map" | "height_refine") => continue,
            _ => anyhow::bail!("不支持的光纬材质参数 {k}"),
        };
    }
    let r = Recipe {
        settings: serde_json::from_value(s)?,
        ..Default::default()
    };
    crate::materials::validate(&r.settings)?;
    Ok((display(d, p)?, r))
}
/// 读取单材质 USDZ 的根层；贴图只从包内取，移动单文件后仍可独立载入。
fn material_asset(
    d: &dyn AbstractData,
    textures: &crate::texture_plugins::Snapshot<'_>,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Recipe> {
    ensure!(
        children(d, "/Model/Geometry")?.is_empty() && children(d, "/Model/Nodes")?.is_empty(),
        "需要单材质 USDZ，请选择材质另存文件而不是模型"
    );
    ensure!(children(d, "/Model/Looks")?.len() == 1, "需要单个材质");
    let p = "/Model/Looks/M0";
    let (_, mut r) = recipe(d, p)?;
    let mut images = HashMap::new();
    for (k, map) in r.maps.iter_mut().chain([&mut r.height_map]).enumerate() {
        if let Some(Value::AssetPath(file)) = attr(d, p, &format!("rayweft:map{k}"))? {
            let image = match images.entry(file.as_str().to_owned()) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let image = textures.resolve(None, &read(e.key())?)?;
                    e.insert(image)
                }
            };
            *map = Some(image.pixels().clone());
        }
    }
    Ok(r)
}
pub(super) fn field(d: &dyn AbstractData, p: &str, k: &str) -> Result<Option<Value>> {
    let path = sdf::Path::new(p)?;
    if !d.has_spec(&path) {
        return Ok(None);
    }
    Ok(d.try_field(&path, k)?.map(|v| v.into_owned()))
}
pub(super) fn attr(d: &dyn AbstractData, p: &str, n: &str) -> Result<Option<Value>> {
    field(d, &format!("{p}.{n}"), "default")
}
pub(super) fn children(d: &dyn AbstractData, p: &str) -> Result<Vec<String>> {
    let Some(Value::TokenVec(v)) = field(d, p, "primChildren")? else {
        return Ok(vec![]);
    };
    Ok(v.iter().map(ToString::to_string).collect())
}
fn display(d: &dyn AbstractData, p: &str) -> Result<String> {
    Ok(match field(d, p, "displayName")? {
        Some(Value::String(s)) => s,
        _ => p.rsplit('/').next().unwrap_or_default().into(),
    })
}
fn index(p: &str, prefix: &str) -> Result<usize> {
    Ok(p.rsplit('/')
        .next()
        .and_then(|s| s.strip_prefix(prefix))
        .context("无效实例引用")?
        .parse()?)
}
pub(in crate::archive) fn scene(
    path: &Path,
    textures: &crate::texture_plugins::Snapshot<'_>,
) -> Result<Document> {
    if path
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("usdz"))
    {
        let mut z = usdz::Archive::open(path)?;
        let d = z.read_root()?;
        decode(&*d, textures, |n| Ok(z.entry(n)?.to_vec()))
    } else {
        let l = sdf::Layer::open(path.to_str().context("路径编码无效")?)?;
        decode(l.data(), textures, |n| texture(path, n))
    }
}
fn decode(
    d: &dyn AbstractData,
    textures: &crate::texture_plugins::Snapshot<'_>,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Document> {
    let mut items = vec![];
    let mut materials = vec![];
    let mut albedos = vec![];
    let mut images = HashMap::new();
    for i in 0..children(d, "/Model/Looks")?.len() {
        let p = format!("/Model/Looks/M{i}");
        let (name, mut r) = recipe(d, &p)?;
        let mut m = json!({"name":name,"color":r.settings.base,"double":r.settings.double,"cutoff":(r.settings.cutoff!=0.).then_some(r.settings.cutoff)});
        for (k, map) in r.maps.iter_mut().chain([&mut r.height_map]).enumerate() {
            if let Some(Value::AssetPath(file)) = attr(d, &p, &format!("rayweft:map{k}"))? {
                let (image, id) = match images.entry(file.as_str().to_owned()) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let image = textures.resolve(None, &read(e.key())?)?;
                        e.insert((image, None::<usize>))
                    }
                };
                *map = Some(image.pixels().clone());
                if k == 0 {
                    m["image"] = json!(*id.get_or_insert_with(|| {
                        albedos.push(image.clone());
                        albedos.len() - 1
                    }));
                }
            }
        }
        materials.push(m);
        items.push((i, name, r));
    }
    let roots = children(d, "/Model/Nodes")?;
    let groups = children(d, "/Model/Geometry")?.len();
    ensure!(!roots.is_empty() && groups > 0, "需要光纬静态 USD 场景");
    let display_present = display::present(d)?;
    let need_nodes = clips::present(d)? || cameras::present(d)? || display_present;
    let mut paths = need_nodes.then(HashMap::new);
    let mut nodes: Vec<Json> = vec![];
    let parent = if roots.len() > 1 {
        nodes.push(
            json!({"name":"Model","matrix":glam::Mat4::IDENTITY.to_cols_array(),"children":[]}),
        );
        Some(0usize)
    } else {
        None
    };
    let mut stack: Vec<_> = roots
        .into_iter()
        .rev()
        .map(|n| (format!("/Model/Nodes/{n}"), parent))
        .collect();
    while let Some((p, parent)) = stack.pop() {
        let i = nodes.len();
        if let Some(paths) = &mut paths {
            ensure!(paths.insert(p.clone(), i).is_none(), "重复的场景路径 {p}");
        }
        if let Some(j) = parent {
            nodes[j]["children"].as_array_mut().unwrap().push(json!(i));
        }
        let Some(Value::Matrix4d(a)) = attr(d, &p, "xformOp:transform")? else {
            anyhow::bail!("缺少节点变换")
        };
        let mut node = json!({"name":display(d,&p)?,"matrix":a.0,"children":[]});
        if let Some(Value::ReferenceListOp(r)) = field(d, &format!("{p}/Shape"), "references")? {
            let target = r
                .explicit_items()
                .first()
                .or_else(|| r.prepended_items().first())
                .context("缺少实例引用")?;
            node["mesh"] = json!(index(target.prim_path.as_str(), "G")?);
        }
        nodes.push(node);
        for c in children(d, &p)?
            .into_iter()
            .rev()
            .filter(|c| c.starts_with('N'))
        {
            stack.push((format!("{p}/{c}"), Some(i)));
        }
    }
    // 复用原生模型解码器的拓扑、索引和属性校验，不落地中间格式。
    let mut b = b"RWAS0001".to_vec();
    let blob = |b: &mut Vec<u8>, v: &[u8]| {
        b.extend((v.len() as u64).to_le_bytes());
        b.extend(v);
    };
    blob(
        &mut b,
        &serde_json::to_vec(
            &json!({"nodes":nodes,"meshes":groups,"materials":materials,"images":albedos.len()}),
        )?,
    );
    for i in 0..groups {
        let g = format!("/Model/Geometry/G{i}");
        let parts: Vec<_> = children(d, &g)?
            .into_iter()
            .filter(|v| v.starts_with("Part"))
            .collect();
        b.extend(u32::try_from(parts.len())?.to_le_bytes());
        for part in parts {
            let p = format!("{g}/{part}");
            let Some(Value::PathListOp(rel)) =
                field(d, &format!("{p}.material:binding"), "targetPaths")?
            else {
                anyhow::bail!("缺少材质绑定")
            };
            let mid = index(
                rel.explicit_items()
                    .first()
                    .or_else(|| rel.prepended_items().first())
                    .context("绑定为空")?
                    .as_str(),
                "M",
            )?;
            let Some(Value::Vec3fVec(pos)) = attr(d, &p, "points")? else {
                anyhow::bail!("无顶点")
            };
            let Some(Value::IntVec(idx)) = attr(d, &p, "faceVertexIndices")? else {
                anyhow::bail!("无索引")
            };
            let n = pos.len();
            ensure!(
                matches!(attr(d,&p,"faceVertexCounts")?,Some(Value::IntVec(v)) if v.len()*3==idx.len()&&v.iter().all(|i|*i==3)),
                "需要三角网格"
            );
            for v in [mid, n, idx.len()] {
                b.extend(u32::try_from(v)?.to_le_bytes());
            }
            for v in pos {
                b.extend_from_slice(bytemuck::bytes_of(&[v.x, v.y, v.z]));
            }
            if let Some(Value::Vec3fVec(v)) = attr(d, &p, "normals")? {
                ensure!(v.len() == n, "法线数量错误");
                for q in v {
                    b.extend_from_slice(bytemuck::bytes_of(&[q.x, q.y, q.z]));
                }
            } else {
                b.resize(b.len() + 12 * n, 0);
            }
            if let Some(Value::Vec2fVec(v)) = attr(d, &p, "primvars:st")? {
                ensure!(v.len() == n, "UV 数量错误");
                for q in v {
                    b.extend_from_slice(bytemuck::bytes_of(&[q.x, 1. - q.y]));
                }
            } else {
                for _ in 0..n {
                    b.extend_from_slice(bytemuck::bytes_of(&[0f32, 1.]));
                }
            }
            b.extend_from_slice(bytemuck::cast_slice(&idx));
        }
    }
    let mut doc = crate::native::from_parts(&b, albedos)?;
    let paths = paths.unwrap_or_default();
    let nodes = if need_nodes {
        clips::read(d, &paths, &mut doc.world, items.len())?
    } else {
        Vec::new()
    };
    // 框装入本次打开的 World 后再解析相机关系；只选开场镜头，不能逐张切换书签。
    let (views, bindings) = cameras::read(d, &paths, &nodes, &doc.world)?;
    views.install(&mut doc.world, &nodes)?;
    // 新档的显示表整表恢复。旧档没有 /Model/Display，install 已按各旧机位的裁剪选择各自迁移。
    if display_present {
        let clip_nodes: std::collections::HashSet<usize> = nodes
            .iter()
            .enumerate()
            .filter(|(_, id)| crate::transforms::clips::clip(&doc.world, **id).is_some())
            .map(|(i, _)| i)
            .collect();
        let mut table = display::read(d, &paths, &clip_nodes)?.context("缺少显示状态表")?;
        table.bindings = bindings
            .iter()
            .enumerate()
            .filter_map(|(slot, id)| id.map(|id| (slot, id)))
            .collect();
        let shots: Vec<Entity> = crate::camera::Views::read(&doc.world)
            .shots()
            .into_iter()
            .map(|shot| shot.id)
            .collect();
        display::install(&mut doc.world, &table, &nodes, &shots)?;
    }
    if let Some(sky) = environment::read(d, read)? {
        doc.world.insert_resource(sky);
    }
    doc.world.insert_resource(Contents {
        enabled: true,
        items,
    });
    Ok(doc)
}
