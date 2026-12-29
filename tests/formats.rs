//! 自生成模型，不将本地项目素材放入仓库。
use rayweft_view::import::{Gltf, Importers, ModelFormat, Obj, Ply, Stl};
use std::fs;

#[path = "formats/clip_archive.rs"]
mod clip_archive;
#[path = "formats/display.rs"]
mod display;
#[path = "formats/environment.rs"]
mod environment;
#[path = "formats/material.rs"]
mod material;
#[path = "formats/physical_clips.rs"]
mod physical_clips;
#[path = "formats/section_svg.rs"]
mod section_svg;
#[path = "formats/selection.rs"]
mod selection;

fn dir() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap()
}
#[test]
fn obj_with_mtl_and_map() {
    let d = dir();
    let root = d.path();
    let path = root.join("椅子.OBJ");
    fs::write(&path,"mtllib test.mtl\no quad\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl wood\nf 1/1 2/2 3/3 4/4\n").unwrap();
    fs::write(
        root.join("test.mtl"),
        "newmtl wood\nKd 1 1 1\nmap_Kd grain.png\n",
    )
    .unwrap();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([120, 64, 20, 255]))
        .save(root.join("grain.png"))
        .unwrap();
    let mut plugins = Importers::default();
    plugins.register(Obj).unwrap();
    let mut doc = plugins.open(&path).unwrap();
    assert_eq!(doc.extract().unwrap().indices.len(), 6);
    assert_eq!(doc.images.len(), 1);
}
#[test]
fn gltf_external_and_embedded_buffers() {
    let d = dir();
    let root = d.path();
    let path = root.join("part.gltf");
    fs::write(
        root.join("mesh data.bin"),
        bytemuck::cast_slice::<f32, u8>(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]),
    )
    .unwrap();
    let doc = serde_json::json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],"buffers":[{"uri":"mesh%20data.bin","byteLength":36},{"uri":"data:application/octet-stream;base64,AAABAAIA","byteLength":6}],"bufferViews":[{"buffer":0,"byteLength":36},{"buffer":1,"byteLength":6}],"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]},{"bufferView":1,"componentType":5123,"type":"SCALAR","count":3}]});
    fs::write(&path, doc.to_string()).unwrap();
    assert_eq!(
        Gltf.open(&path).unwrap().extract().unwrap().indices,
        [0, 1, 2]
    );
}
#[test]
fn stl_and_ply_meshes() {
    let d = dir();
    let root = d.path();
    let path = root.join("model.stl");
    fs::write(&path,"solid part\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid part\n").unwrap();
    assert_eq!(Stl.open(&path).unwrap().extract().unwrap().indices.len(), 3);
    let path = root.join("model.ply");
    fs::write(&path,"ply\nformat ascii 1.0\nelement vertex 4\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n4 0 1 2 3\n").unwrap();
    assert_eq!(Ply.open(&path).unwrap().extract().unwrap().indices.len(), 6);
}
