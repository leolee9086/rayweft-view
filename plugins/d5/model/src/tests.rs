//! 合成归档测试：不依赖外部素材，覆盖 v9/v10/v11、组层级、共享实例与材质绑定。
use super::*;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

fn translation(x: f32, y: f32, z: f32) -> [f32; 16] {
    let mut matrix = IDENTITY;
    matrix[12] = x;
    matrix[13] = y;
    matrix[14] = z;
    matrix
}

fn load_entries(name: &str, entries: &[(&str, Vec<u8>)]) -> Result<Asset> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join(format!("{name}.d5a"));
    {
        let file = std::fs::File::create(&path)?;
        let mut zip = ZipWriter::new(file);
        for (entry, data) in entries {
            zip.start_file(*entry, SimpleFileOptions::default())?;
            zip.write_all(data)?;
        }
        zip.finish()?;
    }
    load(&path)
}

fn assert_point(actual: [f32; 3], expected: [f32; 3]) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1e-6,
            "{actual:?} != {expected:?}"
        );
    }
}

fn assert_points(actual: &[[f32; 3]], expected: &[[f32; 3]]) {
    assert_eq!(actual.len(), expected.len());
    for (a, b) in actual.iter().zip(expected) {
        assert_point(*a, *b);
    }
}

fn assert_translation(matrix: [f32; 16], expected: [f32; 3]) {
    assert_point([matrix[12], matrix[13], matrix[14]], expected);
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_text16(out: &mut Vec<u8>, text: &str) {
    let units: Vec<u16> = text.encode_utf16().collect();
    push_u32(out, units.len() as u32);
    for unit in units {
        out.extend_from_slice(&unit.to_le_bytes());
    }
}

fn push_text8(out: &mut Vec<u8>, text: &str) {
    push_u32(out, text.len() as u32);
    out.extend_from_slice(text.as_bytes());
}

fn push_counted_f32(out: &mut Vec<u8>, values: &[f32]) {
    push_u32(out, values.len() as u32);
    for value in values {
        push_f32(out, *value);
    }
}

fn push_counted_u32(out: &mut Vec<u8>, values: &[u32]) {
    push_u32(out, values.len() as u32);
    for value in values {
        push_u32(out, *value);
    }
}

struct GroupSpec {
    key: &'static str,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

fn triangle(key: &'static str) -> GroupSpec {
    GroupSpec {
        key,
        positions: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]],
        normals: vec![[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
        uv: vec![[0.25, 0.75], [0.5, 0.5], [0.0, 1.0]],
        indices: vec![0, 1, 2],
    }
}

fn mesh_v11(
    metadata: &str,
    descriptors: &[(&str, &str, [f32; 16])],
    groups: &[&GroupSpec],
) -> Vec<u8> {
    let mut out = Vec::new();
    push_u32(&mut out, 11);
    push_text16(&mut out, metadata);
    push_u32(&mut out, 0);
    push_u32(&mut out, descriptors.len() as u32);
    for (key, material, transform) in descriptors {
        push_text16(&mut out, key);
        push_text16(&mut out, material);
        for value in transform {
            push_f32(&mut out, *value);
        }
    }
    push_u32(&mut out, groups.len() as u32);
    for group in groups {
        push_text16(&mut out, group.key);
        let positions: Vec<f32> = group.positions.iter().flatten().copied().collect();
        let normals: Vec<f32> = group.normals.iter().flatten().copied().collect();
        let uv: Vec<f32> = group.uv.iter().flatten().copied().collect();
        push_counted_f32(&mut out, &positions);
        push_counted_f32(&mut out, &normals);
        push_counted_f32(&mut out, &uv);
        push_counted_f32(&mut out, &[]);
        push_counted_u32(&mut out, &group.indices);
    }
    out
}

fn mesh_legacy(
    version: u32,
    metadata: &str,
    groups: &[&GroupSpec],
    descriptors: &[(&str, &str, Vec<f32>)],
) -> Vec<u8> {
    let mut out = Vec::new();
    push_u32(&mut out, version);
    push_text8(&mut out, metadata);
    push_u32(&mut out, groups.len() as u32);
    for group in groups {
        push_text8(&mut out, group.key);
        push_u32(&mut out, group.positions.len() as u32);
        for index in 0..group.positions.len() {
            let p = group.positions[index];
            let uv = group.uv[index];
            let n = group.normals[index];
            for value in [p[0], p[1], p[2], uv[0], uv[1], n[0], n[1], n[2]] {
                push_f32(&mut out, value);
            }
        }
        push_counted_u32(&mut out, &group.indices);
    }
    push_u32(&mut out, descriptors.len() as u32);
    for (key, material, transform) in descriptors {
        push_text8(&mut out, key);
        push_text8(&mut out, material);
        for value in transform {
            push_f32(&mut out, *value);
        }
    }
    if version == 10 {
        push_u32(&mut out, 0);
    }
    out
}

fn mat_info(params: &[(&str, u32, &str)]) -> String {
    let list: Vec<Value> = params
        .iter()
        .map(|(name, kind, value)| {
            json!({"name": name, "type": kind, "value": value, "group": "", "default": false, "fromPlugin": 0})
        })
        .collect();
    serde_json::to_string(&list).unwrap()
}

fn info_json(keys: &[&str], elements: &[(usize, &str, Option<String>)]) -> Vec<u8> {
    let mut list = Vec::new();
    for (index, title, mat_info) in elements {
        let mut data = serde_json::Map::new();
        data.insert("id".to_owned(), json!(format!("id{index}")));
        if !title.is_empty() {
            data.insert("title".to_owned(), json!(title));
        }
        if let Some(mat_info) = mat_info {
            data.insert("matInfo".to_owned(), json!(mat_info));
        }
        list.push(json!({
            "materialIndex": index,
            "elementName": "",
            "materialData": Value::Object(data)
        }));
    }
    let detail = json!({
        "detailVersion": 1,
        "styleDatas": [{"bActive": true, "styleId": "s", "elements": list}]
    })
    .to_string();
    serde_json::to_vec(&json!({
        "productId": "p",
        "detailInfo": detail,
        "material_MapKey": keys,
        "infoVersion": 1
    }))
    .unwrap()
}

fn groupinfo(groups: &[(&str, &str, &str)], models: &[(&str, &str, &str, [f32; 3])]) -> Vec<u8> {
    let groups: Vec<Value> = groups
        .iter()
        .map(|(id, title, parent)| json!({"id": id, "title": title, "parent": parent}))
        .collect();
    let models: Vec<Value> = models
        .iter()
        .map(|(id, title, parent, t)| {
            json!({
                "id": id,
                "title": title,
                "parent": parent,
                "transform": {
                    "rotation": {"x": 0.0, "y": 0.0, "z": 0.0, "w": 1.0},
                    "translation": {"x": t[0], "y": t[1], "z": t[2]},
                    "scale3D": {"x": 1.0, "y": 1.0, "z": 1.0}
                },
                "autoAlignToWorld": false
            })
        })
        .collect();
    serde_json::to_vec(&json!({
        "resourceDependsType": 0,
        "models": models,
        "groups": groups
    }))
    .unwrap()
}

fn simple_info() -> Vec<u8> {
    let params = mat_info(&[
        (
            "Diffuse (Color)",
            2,
            "(R=0.500000,G=0.250000,B=0.125000,A=1.000000)",
        ),
        ("Utiling", 1, "X=2.000000 Y=0.000000 Z=0.000000"),
        ("Roughness", 1, "X=0.400000 Y=0.000000 Z=0.000000"),
    ]);
    info_json(&["Grp"], &[(0, "石材", Some(params))])
}

#[test]
fn v11_single_bundle_rotates_to_y_up() -> Result<()> {
    let group = triangle("Grp");
    let metadata = json!({"triangleCount": 1}).to_string();
    let mesh = mesh_v11(
        &metadata,
        &[("Grp", "Grp", translation(10.0, 20.0, 30.0))],
        &[&group],
    );
    let asset = load_entries(
        "sample",
        &[("1.d5mesh", mesh), ("info.json", simple_info())],
    )?;
    assert_eq!(asset.roots, vec![0]);
    assert_eq!(asset.nodes[0].children, vec![1]);
    assert_eq!(asset.nodes[1].mesh, Some(0));
    assert_eq!(asset.nodes[1].name, "Grp");
    assert_eq!(asset.meshes.len(), 1);
    let part = &asset.meshes[0][0];
    assert_points(
        &part.positions,
        &[
            [0.01, 0.03, -0.02],
            [0.04, 0.06, -0.05],
            [0.07, 0.09, -0.08],
        ],
    );
    assert_eq!(
        part.normals,
        vec![[0.0, 1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]]
    );
    // D5Mesh 的 UV 是顶左原点原始值，不翻转。
    assert_eq!(part.uv, vec![[0.25, 0.75], [0.5, 0.5], [0.0, 1.0]]);
    assert_eq!(part.indices, vec![0, 1, 2]);
    assert_eq!(part.material, 0);
    let matrix = asset.nodes[1].matrix;
    assert_translation(matrix, [0.1, 0.3, -0.2]);
    assert_eq!(asset.materials.len(), 1);
    assert!(!asset.materials[0].name.is_empty());
    assert!(
        !asset
            .warnings
            .iter()
            .any(|w| w.contains("尾随") || w.contains("元数据")),
        "{:?}",
        asset.warnings
    );
    Ok(())
}

#[test]
fn v10_instances_share_one_mesh() -> Result<()> {
    let group = triangle("proto");
    let descriptors = [
        (
            "proto",
            "Mat",
            vec![1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        ),
        (
            "proto",
            "Mat",
            vec![4.0, 5.0, 6.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        ),
        (
            "proto",
            "Mat",
            vec![7.0, 8.0, 9.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        ),
    ];
    let metadata = json!({"triangleCount": 3}).to_string();
    let mesh = mesh_legacy(10, &metadata, &[&group], &descriptors);
    let params = mat_info(&[("Roughness", 1, "X=0.500000 Y=0.000000 Z=0.000000")]);
    let info = info_json(&["Mat"], &[(0, "M", Some(params))]);
    let asset = load_entries("instances", &[("1.d5mesh", mesh), ("info.json", info)])?;
    assert_eq!(asset.meshes.len(), 1);
    let instances: Vec<_> = asset
        .nodes
        .iter()
        .filter(|node| node.mesh.is_some())
        .collect();
    assert_eq!(instances.len(), 3);
    assert!(instances.iter().all(|node| node.mesh == Some(0)));
    assert_eq!(asset.nodes[0].children, vec![1, 2, 3]);
    let first = instances[0].matrix;
    assert_translation(first, [0.01, 0.03, -0.02]);
    let second = instances[1].matrix;
    assert_translation(second, [0.04, 0.06, -0.05]);
    let part = &asset.meshes[0][0];
    assert_point(part.positions[0], [0.01, 0.03, -0.02]);
    assert_eq!(part.normals[0], [0.0, 1.0, 0.0]);
    assert_eq!(part.uv[0], [0.25, 0.75]);
    assert!(
        !asset.warnings.iter().any(|w| w.contains("元数据")),
        "{:?}",
        asset.warnings
    );
    Ok(())
}

#[test]
fn v9_matrix_and_mesh_names() -> Result<()> {
    let group = triangle("Grp");
    let metadata = json!({"triangleCount": 1}).to_string();
    let mesh = mesh_legacy(
        9,
        &metadata,
        &[&group],
        &[("Grp", "MeshName", translation(1.0, 2.0, 3.0).to_vec())],
    );
    let asset = load_entries(
        "legacy9",
        &[("1.d5mesh", mesh), ("info.json", simple_info())],
    )?;
    assert_eq!(asset.nodes.len(), 2);
    assert_eq!(asset.nodes[1].name, "MeshName");
    assert_eq!(asset.nodes[1].mesh, Some(0));
    let matrix = asset.nodes[1].matrix;
    assert_translation(matrix, [0.01, 0.03, -0.02]);
    assert_eq!(asset.materials.len(), 1);
    Ok(())
}

#[test]
fn groupinfo_builds_parent_first_hierarchy() -> Result<()> {
    let group = triangle("Grp");
    let metadata = json!({"triangleCount": 1}).to_string();
    let mesh = mesh_v11(&metadata, &[("Grp", "Grp", IDENTITY)], &[&group]);
    let info_g = groupinfo(
        &[("G1", "组 根", ""), ("G2", "组 子", "G1")],
        &[("bundleA", "模型", "G2", [0.0, 0.0, 5.0])],
    );
    let asset = load_entries(
        "hier",
        &[
            ("bundleA/1.d5mesh", mesh),
            ("bundleA/info.json", simple_info()),
            ("groupinfo.json", info_g),
        ],
    )?;
    assert_eq!(asset.roots, vec![0]);
    assert_eq!(asset.nodes[0].name, "组 根");
    assert_eq!(asset.nodes[0].children, vec![1]);
    assert_eq!(asset.nodes[1].name, "组 子");
    assert_eq!(asset.nodes[1].children, vec![2]);
    assert_eq!(asset.nodes[2].name, "模型");
    assert_eq!(asset.nodes[2].children, vec![3]);
    assert_eq!(asset.nodes[3].mesh, Some(0));
    let matrix = asset.nodes[2].matrix;
    assert_translation(matrix, [0.0, 0.05, 0.0]);
    // 父节点优先：每个子节点下标都大于父节点。
    for (index, node) in asset.nodes.iter().enumerate() {
        assert!(node.children.iter().all(|child| *child > index));
    }
    Ok(())
}

#[test]
fn unordered_groups_keep_siblings_and_repeated_models() -> Result<()> {
    let mesh = mesh_v11("{}", &[("Grp", "Grp", IDENTITY)], &[&triangle("Grp")]);
    let groups = groupinfo(
        &[("a", "左", "R"), ("b", "右", "r"), ("r", "根", "")],
        &[("x", "一", "a", [0.; 3]), ("x", "二", "b", [100., 0., 0.])],
    );
    let asset = load_entries("tree", &[("x/1.d5mesh", mesh), ("groupinfo.json", groups)])?;
    assert_eq!(asset.roots, [0]);
    assert_eq!(asset.nodes[0].name, "根");
    assert_eq!(asset.nodes[0].children, [1, 2]);
    assert_eq!(asset.nodes[1].name, "左");
    assert_eq!(asset.nodes[2].name, "右");
    for (i, node) in asset.nodes.iter().enumerate() {
        assert!(node.children.iter().all(|c| *c > i));
    }
    let left = &asset.nodes[asset.nodes[1].children[0]];
    let right = &asset.nodes[asset.nodes[2].children[0]];
    assert_translation(right.matrix, [1., 0., 0.]);
    assert_eq!(asset.nodes[left.children[0]].mesh, Some(0));
    assert_eq!(asset.nodes[right.children[0]].mesh, Some(0));
    assert_eq!(asset.meshes.len(), 1);
    Ok(())
}

#[test]
fn invalid_group_trees_and_out_of_range_material_index() -> Result<()> {
    for groups in [
        vec![("g", "", ""), ("G", "", "")],
        vec![("g", "", "g")],
        vec![("r", "", ""), ("g", "", "h"), ("h", "", "g")],
    ] {
        let value = serde_json::from_slice(&groupinfo(&groups, &[]))?;
        let (info, _) = group::parse_group_info(&value);
        assert!(group::parent_first(&info.groups).is_err());
    }
    let info = info_json(
        &["ok"],
        &[(usize::MAX, "错误的槽号", None), (0, "有效", None)],
    );
    let info = group::parse_info(&serde_json::from_slice(&info)?);
    assert_eq!(info.slots.len(), 1);
    assert_eq!(info.slots[0].as_ref().unwrap()["title"], "有效");
    Ok(())
}

#[test]
fn missing_info_uses_named_default_material() -> Result<()> {
    let group = triangle("Grp");
    let metadata = json!({"triangleCount": 1}).to_string();
    let mesh = mesh_v11(&metadata, &[("Grp", "MatName", IDENTITY)], &[&group]);
    let asset = load_entries("noinfo", &[("1.d5mesh", mesh)])?;
    assert_eq!(asset.materials.len(), 1);
    assert_eq!(asset.materials[0].name, "MatName");
    assert_eq!(asset.meshes[0][0].material, 0);
    assert!(
        asset.warnings.iter().any(|w| w.contains("info.json")),
        "{:?}",
        asset.warnings
    );
    Ok(())
}

#[test]
fn protected_payload_is_reported_not_decoded() -> Result<()> {
    let mut mesh = Vec::new();
    push_u32(&mut mesh, 0x206c_6c41);
    mesh.extend_from_slice(b"All those moments will be lost in time, like tears in rain");
    let error = load_entries("protected", &[("1.d5mesh", mesh)]).unwrap_err();
    assert!(format!("{error:#}").contains("受保护"), "{error:#}");
    Ok(())
}

#[test]
fn group_without_descriptor_still_instantiates() -> Result<()> {
    let described = triangle("Grp");
    let orphan = triangle("Orphan");
    let metadata = json!({"triangleCount": 2}).to_string();
    let mesh = mesh_v11(
        &metadata,
        &[("Grp", "Grp", IDENTITY)],
        &[&described, &orphan],
    );
    let asset = load_entries(
        "orphan",
        &[("1.d5mesh", mesh), ("info.json", simple_info())],
    )?;
    assert_eq!(asset.nodes.len(), 3);
    assert_eq!(asset.nodes[1].name, "Grp");
    assert_eq!(asset.nodes[2].name, "Orphan");
    assert_eq!(asset.nodes[2].matrix, IDENTITY);
    assert_eq!(asset.nodes[2].mesh, Some(1));
    assert_eq!(asset.materials.len(), 2);
    assert_eq!(asset.materials[asset.meshes[1][0].material].name, "Orphan");
    assert!(
        asset.warnings.iter().any(|w| w.contains("没有描述项")),
        "{:?}",
        asset.warnings
    );
    Ok(())
}

#[test]
fn groupinfo_missing_bundle_warns() -> Result<()> {
    let group = triangle("Grp");
    let metadata = json!({"triangleCount": 1}).to_string();
    let mesh = mesh_v11(&metadata, &[("Grp", "Grp", IDENTITY)], &[&group]);
    let info_g = groupinfo(&[("G1", "组", "")], &[("ghost", "缺失", "G1", [0.0; 3])]);
    let asset = load_entries(
        "missing",
        &[
            ("real/1.d5mesh", mesh),
            ("real/info.json", simple_info()),
            ("groupinfo.json", info_g),
        ],
    )?;
    assert!(
        asset.warnings.iter().any(|w| w.contains("ghost")),
        "{:?}",
        asset.warnings
    );
    assert!(
        asset
            .warnings
            .iter()
            .any(|w| w.contains("未被 groupinfo 引用")),
        "{:?}",
        asset.warnings
    );
    assert_eq!(asset.roots, vec![0, 1]);
    Ok(())
}

#[test]
fn repeated_material_slots_share_one_material() -> Result<()> {
    let first = triangle("A");
    let second = triangle("B");
    let metadata = json!({"triangleCount": 2}).to_string();
    let mesh = mesh_v11(
        &metadata,
        &[("A", "Mat", IDENTITY), ("B", "Other", IDENTITY)],
        &[&first, &second],
    );
    let mat = mat_info(&[("Roughness", 1, "X=0.300000 Y=0.000000 Z=0.000000")]);
    let other = mat_info(&[("Metallic", 1, "X=0.900000 Y=0.000000 Z=0.000000")]);
    let info = info_json(
        &["Mat", "Mat", "Other"],
        &[
            (0, "金属", Some(mat)),
            (1, "", None),
            (2, "其它", Some(other)),
        ],
    );
    let asset = load_entries("slots", &[("1.d5mesh", mesh), ("info.json", info)])?;
    assert_eq!(asset.materials.len(), 2);
    assert_eq!(asset.meshes[0][0].material, 0);
    assert_eq!(asset.meshes[1][0].material, 1);
    assert_eq!(asset.nodes[1].mesh, Some(0));
    assert_eq!(asset.nodes[2].mesh, Some(1));
    Ok(())
}
