//! 普通 D5A 模型读取：D5Mesh v9/10/11、分组层级、共享实例、材质绑定与资源检查。
mod group;
mod legacy;
mod mesh;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, bail};
use d5_core::{Archive, Asset, Material, Node, Part};
use glam::Mat4;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// D5Mesh 载荷是 Unreal 的 Z 上坐标，资产契约是右手米 Y 上。
/// Rx(-90°) 把 (x,y,z) 变成 (x,z,-y)。
fn y_up() -> Mat4 {
    Mat4::from_cols_array(&[
        1.0, 0.0, 0.0, 0.0, //
        0.0, 0.0, -1.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ])
}

/// D5 的顶点与变换以厘米计；资产契约是米。世界尺度统一乘 0.01。
const CENTIMETERS_TO_METERS: f32 = 0.01;

/// 局部矩阵共轭到 Y 上空间：R·M·Rᵀ，再把平移列换算成米。
/// 顶点按同样旋转并乘 0.01，世界变换不变。
fn to_meters_matrix(matrix: &[f32; 16]) -> [f32; 16] {
    let rotation = y_up();
    let mut converted =
        (rotation * Mat4::from_cols_array(matrix) * rotation.transpose()).to_cols_array();
    for value in &mut converted[12..15] {
        *value *= CENTIMETERS_TO_METERS;
    }
    converted
}

/// 位置：Z 上转 Y 上并换算成米。
fn to_meters_position(point: [f32; 3]) -> [f32; 3] {
    [
        point[0] * CENTIMETERS_TO_METERS,
        point[2] * CENTIMETERS_TO_METERS,
        -point[1] * CENTIMETERS_TO_METERS,
    ]
}

/// 法线只旋转，不缩放。
fn to_y_up_normal(normal: [f32; 3]) -> [f32; 3] {
    [normal[0], normal[2], -normal[1]]
}

struct Bundle {
    /// 子包目录（模型 id）；根目录子包为空串。
    prefix: String,
    mesh: String,
    info: Option<String>,
}

/// 一个实例：名称、已共轭到 Y 上的局部矩阵、共享网格索引。
struct InstanceSpec {
    name: String,
    transform: [f32; 16],
    mesh: usize,
}

/// 子包解析结果：几何已写入 asset.meshes，这里只留实例表，不再持有顶点。
struct BundleData {
    /// 组顺序、组内描述项顺序；无描述项的组带一个兜底实例。
    instances: Vec<InstanceSpec>,
}

/// 读取一个 D5A：普通 D5Mesh 走本模块，旧版 FBX 交给同包 legacy。
pub fn load(path: &Path) -> Result<Asset> {
    let mut archive = Archive::open(path)?;
    let names = archive.names().to_vec();
    let lookup: HashMap<String, String> = names
        .iter()
        .map(|name| (name.to_lowercase(), name.clone()))
        .collect();
    let bundles = collect_bundles(&names, &lookup);
    if bundles.is_empty() {
        if names
            .iter()
            .any(|name| name.to_lowercase().ends_with(".fbx"))
        {
            return legacy::load(&mut archive);
        }
        bail!("归档中没有 D5Mesh 或旧版 FBX 模型");
    }

    let mut asset = Asset::default();
    let mut warnings: Vec<String> = Vec::new();
    let group_info = read_group_info(&mut archive, &lookup, &mut warnings);

    let by_id: HashMap<String, usize> = bundles
        .iter()
        .enumerate()
        .map(|(index, bundle)| (bundle.prefix.to_lowercase(), index))
        .collect();
    let mut order: Vec<usize> = Vec::with_capacity(bundles.len());
    let mut scheduled = vec![false; bundles.len()];
    if let Some(info) = &group_info {
        for model in &info.models {
            if let Some(&index) = by_id.get(&model.id.to_lowercase())
                && !scheduled[index]
            {
                scheduled[index] = true;
                order.push(index);
            }
        }
    }
    for (index, _) in bundles.iter().enumerate() {
        if !scheduled[index] {
            scheduled[index] = true;
            order.push(index);
        }
    }

    let mut data: Vec<Option<BundleData>> = (0..bundles.len()).map(|_| None).collect();
    for &index in &order {
        let bundle = &bundles[index];
        let bytes = archive
            .read(&bundle.mesh)
            .with_context(|| format!("读取 {} 失败", bundle.mesh))?;
        let parsed = mesh::parse(&bytes).with_context(|| format!("解析 {} 失败", bundle.mesh))?;
        for warning in &parsed.warnings {
            warnings.push(format!("{}: {warning}", bundle.mesh));
        }
        let info = read_info(&mut archive, bundle, &mut warnings);
        let (by_key, slot_materials) = match &info {
            Some(info) => load_materials(
                &mut archive,
                &mut asset,
                &mut warnings,
                info,
                bundle.info.as_deref().unwrap_or_default(),
            ),
            None => (HashMap::new(), Vec::new()),
        };
        let mut defaults: HashMap<String, usize> = HashMap::new();
        let mut warned: HashSet<String> = HashSet::new();
        let mut descriptor_material = vec![0usize; parsed.descriptors.len()];
        for (descriptor_index, descriptor) in parsed.descriptors.iter().enumerate() {
            let group_key = descriptor
                .group
                .map(|group| parsed.groups[group].key.as_str())
                .unwrap_or_default();
            let found = by_key
                .get(&descriptor.material.to_lowercase())
                .or_else(|| by_key.get(&group_key.to_lowercase()))
                .copied()
                .or_else(|| slot_materials.get(descriptor_index).copied().flatten())
                .or_else(|| {
                    descriptor
                        .group
                        .and_then(|group| slot_materials.get(group).copied().flatten())
                });
            descriptor_material[descriptor_index] = match found {
                Some(material) => material,
                None => {
                    let name = if descriptor.material.is_empty() {
                        group_key
                    } else {
                        descriptor.material.as_str()
                    };
                    if warned.insert(name.to_lowercase()) {
                        warnings.push(format!(
                            "{}: 材质 {name} 没有定义，使用默认材质",
                            bundle.mesh
                        ));
                    }
                    default_material(&mut asset, &mut defaults, name)
                }
            };
        }
        // 按几何组建一次描述项索引，后续按组遍历不再扫描全部描述项。
        let mut by_group: Vec<Vec<usize>> = vec![Vec::new(); parsed.groups.len()];
        for (descriptor_index, descriptor) in parsed.descriptors.iter().enumerate() {
            if let Some(group) = descriptor.group
                && group < by_group.len()
            {
                by_group[group].push(descriptor_index);
            }
        }
        let mut meshes: HashMap<(usize, usize), usize> = HashMap::new();
        let mut instances: Vec<InstanceSpec> = Vec::with_capacity(parsed.descriptors.len());
        for (group_index, group) in parsed.groups.iter().enumerate() {
            let members = &by_group[group_index];
            if members.is_empty() {
                let material = default_material(&mut asset, &mut defaults, &group.key);
                let mesh = mesh_for(&mut asset, &mut meshes, group_index, material, group);
                instances.push(InstanceSpec {
                    name: group.key.clone(),
                    transform: group::identity(),
                    mesh,
                });
                continue;
            }
            for &descriptor_index in members {
                let descriptor = &parsed.descriptors[descriptor_index];
                let material = descriptor_material[descriptor_index];
                let mesh = mesh_for(&mut asset, &mut meshes, group_index, material, group);
                let name = if !descriptor.mesh_name.is_empty() {
                    descriptor.mesh_name.clone()
                } else if !descriptor.material.is_empty() {
                    descriptor.material.clone()
                } else {
                    group.key.clone()
                };
                instances.push(InstanceSpec {
                    name,
                    transform: to_meters_matrix(&descriptor.transform),
                    mesh,
                });
            }
        }
        data[index] = Some(BundleData { instances });
    }

    let stem = path
        .file_stem()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".to_owned());
    let mut roots: Vec<usize> = Vec::new();
    let mut group_nodes: HashMap<String, usize> = HashMap::new();
    if let Some(info) = &group_info {
        for node in group::parent_first(&info.groups)? {
            let name = if node.title.is_empty() {
                node.id.clone()
            } else {
                node.title.clone()
            };
            let index = push_node(&mut asset, name, group::identity(), None);
            group_nodes.insert(node.id.to_lowercase(), index);
            if node.parent.is_empty() {
                roots.push(index);
            } else if let Some(&parent) = group_nodes.get(&node.parent.to_lowercase()) {
                asset.nodes[parent].children.push(index);
            } else {
                warnings.push(format!("组 {} 的父组 {} 不存在", node.title, node.parent));
                roots.push(index);
            }
        }
    }

    let mut referenced = vec![false; bundles.len()];
    if let Some(info) = &group_info {
        for model in &info.models {
            let Some(&bundle_index) = by_id.get(&model.id.to_lowercase()) else {
                warnings.push(format!("groupinfo 引用的子包 {} 缺失", model.id));
                continue;
            };
            referenced[bundle_index] = true;
            let name = if model.title.is_empty() {
                display_name(&bundles[bundle_index], &stem)
            } else {
                model.title.clone()
            };
            let node = push_node(&mut asset, name, to_meters_matrix(&model.transform), None);
            let parent = model.parent.to_lowercase();
            if parent.is_empty() {
                roots.push(node);
            } else if let Some(&parent) = group_nodes.get(&parent) {
                asset.nodes[parent].children.push(node);
            } else {
                warnings.push(format!(
                    "模型 {} 的父组 {} 不存在",
                    model.title, model.parent
                ));
                roots.push(node);
            }
            if let Some(bundle) = &data[bundle_index] {
                instantiate(&mut asset, bundle, node);
            }
        }
    }
    for (index, bundle) in bundles.iter().enumerate() {
        if referenced[index] {
            continue;
        }
        if group_info.is_some() {
            warnings.push(format!("子包 {} 未被 groupinfo 引用", bundle.mesh));
        }
        let node = push_node(
            &mut asset,
            display_name(bundle, &stem),
            group::identity(),
            None,
        );
        roots.push(node);
        if let Some(data) = &data[index] {
            instantiate(&mut asset, data, node);
        }
    }
    if bundles.len() > 1 && group_info.is_none() {
        warnings.push("多子包归档缺少 groupinfo.json，子包按各自局部坐标显示".to_owned());
    }

    asset.roots = roots;
    // 共享材质模块经 from_json 写入的警告已在 asset.warnings 中，这里只追加。
    asset.warnings.extend(warnings);
    Ok(asset)
}

/// 取或建一个 (几何组, 材质) 的共享网格；顶点按 Y 上旋转，UV 保持顶左原点原始值。
fn mesh_for(
    asset: &mut Asset,
    cache: &mut HashMap<(usize, usize), usize>,
    group_index: usize,
    material: usize,
    group: &mesh::Group,
) -> usize {
    if let Some(&index) = cache.get(&(group_index, material)) {
        return index;
    }
    let part = Part {
        material,
        positions: group
            .positions
            .iter()
            .map(|p| to_meters_position(*p))
            .collect(),
        normals: group.normals.iter().map(|n| to_y_up_normal(*n)).collect(),
        uv: group.uv.clone(),
        indices: group.indices.clone(),
    };
    let index = asset.meshes.len();
    asset.meshes.push(vec![part]);
    cache.insert((group_index, material), index);
    index
}

fn display_name(bundle: &Bundle, stem: &str) -> String {
    if bundle.prefix.is_empty() {
        stem.to_owned()
    } else {
        bundle.prefix.clone()
    }
}

/// 把子包的实例表挂到子包节点下：同一共享网格可被多个实例节点引用。
fn instantiate(asset: &mut Asset, data: &BundleData, parent: usize) {
    let mut children = Vec::with_capacity(data.instances.len());
    for spec in &data.instances {
        let node = push_node(asset, spec.name.clone(), spec.transform, Some(spec.mesh));
        children.push(node);
    }
    asset.nodes[parent].children = children;
}

fn push_node(asset: &mut Asset, name: String, matrix: [f32; 16], mesh: Option<usize>) -> usize {
    let index = asset.nodes.len();
    asset.nodes.push(Node {
        name,
        matrix,
        mesh,
        children: Vec::new(),
    });
    index
}

fn collect_bundles(names: &[String], lookup: &HashMap<String, String>) -> Vec<Bundle> {
    let mut order: Vec<String> = Vec::new();
    let mut meshes: HashMap<String, Vec<String>> = HashMap::new();
    for name in names {
        if !name.to_lowercase().ends_with(".d5mesh") {
            continue;
        }
        let key = dir_of(name).to_lowercase();
        if !meshes.contains_key(&key) {
            order.push(key.clone());
        }
        meshes.entry(key).or_default().push(name.clone());
    }
    let mut bundles = Vec::with_capacity(order.len());
    for key in order {
        let Some(entries) = meshes.remove(&key) else {
            continue;
        };
        let mesh = entries
            .iter()
            .find(|name| basename(name).eq_ignore_ascii_case("1.d5mesh"))
            .cloned()
            .unwrap_or_else(|| entries[0].clone());
        let prefix = dir_of(&mesh);
        let info_name = if prefix.is_empty() {
            "info.json".to_owned()
        } else {
            format!("{prefix}/info.json")
        };
        let info = lookup.get(&info_name.to_lowercase()).cloned();
        bundles.push(Bundle { prefix, mesh, info });
    }
    bundles
}

fn dir_of(name: &str) -> String {
    match name.rsplit_once('/') {
        Some((dir, _)) => dir.to_owned(),
        None => String::new(),
    }
}

fn basename(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

fn read_group_info(
    archive: &mut Archive,
    lookup: &HashMap<String, String>,
    warnings: &mut Vec<String>,
) -> Option<group::GroupInfo> {
    let entry = lookup.get("groupinfo.json")?;
    let value = read_json(archive, entry, warnings)?;
    let (info, mut notes) = group::parse_group_info(&value);
    warnings.append(&mut notes);
    Some(info)
}

fn read_info(
    archive: &mut Archive,
    bundle: &Bundle,
    warnings: &mut Vec<String>,
) -> Option<group::Info> {
    let Some(entry) = bundle.info.as_deref() else {
        warnings.push(format!("{} 缺少 info.json，使用默认材质", bundle.mesh));
        return None;
    };
    let value = read_json(archive, entry, warnings)?;
    Some(group::parse_info(&value))
}

fn read_json(archive: &mut Archive, entry: &str, warnings: &mut Vec<String>) -> Option<Value> {
    let bytes = match archive.read(entry) {
        Ok(bytes) => bytes,
        Err(error) => {
            warnings.push(format!("{entry} 读取失败: {error:#}"));
            return None;
        }
    };
    let text = match d5_core::text(&bytes) {
        Ok(text) => text,
        Err(error) => {
            warnings.push(format!("{entry} 文本解码失败: {error:#}"));
            return None;
        }
    };
    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            warnings.push(format!("{entry} 不是有效 JSON: {error}"));
            None
        }
    }
}

/// 每个材质键只取最完整的槽位调用共享材质读取；重复槽复用同一材质索引。
fn load_materials(
    archive: &mut Archive,
    asset: &mut Asset,
    warnings: &mut Vec<String>,
    info: &group::Info,
    base: &str,
) -> (HashMap<String, usize>, Vec<Option<usize>>) {
    let mut best: HashMap<String, usize> = HashMap::new();
    for slot in 0..info.slots.len() {
        let Some(key) = info.keys.get(slot) else {
            continue;
        };
        let key = key.to_lowercase();
        if key.is_empty() {
            continue;
        }
        let score = completeness(info.slots[slot].as_ref());
        let replace = match best.get(&key) {
            Some(&current) => completeness(info.slots[current].as_ref()) < score,
            None => true,
        };
        if replace {
            best.insert(key, slot);
        }
    }
    let mut order: Vec<(usize, String)> = best.into_iter().map(|(key, slot)| (slot, key)).collect();
    order.sort();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for (slot, key) in order {
        let value = info.slots[slot].clone().unwrap_or(Value::Null);
        let title = value
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        let fallback = title
            .clone()
            .or_else(|| info.keys.get(slot).cloned())
            .unwrap_or_else(|| key.clone());
        let mut material = match d5_core::material::from_json(archive, asset, base, &value) {
            Ok(material) => material,
            Err(error) => {
                warnings.push(format!("材质 {fallback} 解析失败，使用默认参数: {error:#}"));
                Material {
                    name: fallback.clone(),
                    ..Material::default()
                }
            }
        };
        if material.name.is_empty() {
            material.name = fallback;
        }
        let index = asset.materials.len();
        asset.materials.push(material);
        by_key.insert(key, index);
    }
    let mut slot_materials = Vec::with_capacity(info.slots.len());
    for slot in 0..info.slots.len() {
        let material = info
            .keys
            .get(slot)
            .map(|key| key.to_lowercase())
            .and_then(|key| by_key.get(&key).copied());
        slot_materials.push(material);
    }
    (by_key, slot_materials)
}

/// 槽位完整度：带 matInfo 参数的最完整；只有 id 的重复槽最低。
fn completeness(data: Option<&Value>) -> usize {
    let Some(Value::Object(map)) = data else {
        return 0;
    };
    let params = map
        .get("matInfo")
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| value.as_array().map(Vec::len))
        .unwrap_or(0);
    let title = map
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(|title| !title.is_empty()) as usize;
    params * 1000 + title * 100 + map.len()
}

fn default_material(asset: &mut Asset, cache: &mut HashMap<String, usize>, name: &str) -> usize {
    let key = name.to_lowercase();
    if let Some(&index) = cache.get(&key) {
        return index;
    }
    let index = asset.materials.len();
    let material = Material {
        name: if name.is_empty() { "D5 Default" } else { name }.to_owned(),
        ..Material::default()
    };
    asset.materials.push(material);
    cache.insert(key, index);
    index
}
