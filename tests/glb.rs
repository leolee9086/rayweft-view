use rayweft_view::scene::{Document, Geometry};
use serde_json::json;
use std::sync::Arc;

// 一份网格、两个实例，其中一个挂在平移的父节点下。
fn sample(last: u8) -> Vec<u8> {
    let mut json=serde_json::to_vec(&json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,2]}],
        "nodes":[{"translation":[2,0,0],"children":[1]},{"mesh":0,"translation":[0,3,0]},{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],
        "buffers":[{"byteLength":40}],"bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":3}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]},{"bufferView":1,"componentType":5121,"type":"SCALAR","count":3}]
    })).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bytes = b"glTF".to_vec();
    for n in [2u32, 28 + json.len() as u32 + 40, json.len() as u32] {
        bytes.extend(n.to_le_bytes());
    }
    bytes.extend(b"JSON");
    bytes.extend(json);
    bytes.extend(40u32.to_le_bytes());
    bytes.extend(b"BIN\0");
    for v in [0f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend([0, 1, last, 0]);
    bytes
}
#[test]
fn instances_share_mesh_and_inherit_transform() {
    let mut doc = Document::parse(&sample(2)).unwrap();
    let mut query = doc.world.query::<&Geometry>();
    let meshes: Vec<_> = query.iter(&doc.world).collect();
    assert_eq!(meshes.len(), 2);
    assert!(Arc::ptr_eq(&meshes[0].0, &meshes[1].0));
    let raster = doc.extract().unwrap();
    assert_eq!(raster.max.to_array(), [3., 4., 0.]);
    assert_eq!(raster.indices, [0, 1, 2]);
    assert_eq!(raster.vertices.len(), 3);
    assert_eq!(raster.triangles, 2);
    assert_eq!(raster.batches.len(), 1);
    assert_eq!(raster.batches[0].instances, 0..2);
    assert_eq!(raster.entities.len(), 2);
    assert_ne!(raster.transforms[0], raster.transforms[1]);
}
#[test]
fn rejects_out_of_bounds_indices() {
    assert!(Document::parse(&sample(3)).is_err());
}
#[test]
fn rejects_truncation() {
    let bytes = sample(2);
    assert!(Document::parse(&bytes[..bytes.len() - 10]).is_err());
}
