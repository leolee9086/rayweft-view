//! Generate a 96 MiB unindexed terrain for reproducible CPU and GPU startup tests.
use anyhow::{Context, Result};
use serde_json::json;
use std::{
    fs::File,
    io::{BufWriter, Write},
};
const NX: u32 = 1024;
const NZ: u32 = 512;
const COUNT: u32 = NX * NZ * 6;
const LENGTH: u32 = COUNT * 32;
fn vertex(i: u32, j: u32) -> [f32; 8] {
    let u = i as f32 / NX as f32;
    let v = j as f32 / NZ as f32;
    let x = 2. * u - 1.;
    let z = v - 0.5;
    let (sx, cx) = (12. * x).sin_cos();
    let (sz, cz) = (10. * z).sin_cos();
    let n = glam::Vec3::new(-1.2 * cx * sz, 1., -sx * cz).normalize();
    [x, 0.1 * sx * sz, z, n.x, n.y, n.z, u, v]
}
fn main() -> Result<()> {
    let output = std::env::args_os().nth(1).context("pass a new GLB path")?;
    let mut out = BufWriter::new(File::create_new(output)?);
    let mut header = serde_json::to_vec(&json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2},"material":0}]}],
        "materials":[{"pbrMetallicRoughness":{"baseColorFactor":[0.25,0.55,0.9,1.0],"metallicFactor":0.2,"roughnessFactor":0.42}}],
        "buffers":[{"byteLength":LENGTH}],"bufferViews":[{"buffer":0,"byteLength":LENGTH,"byteStride":32,"target":34962}],
        "accessors":[{"bufferView":0,"byteOffset":0,"componentType":5126,"type":"VEC3","count":COUNT,"min":[-1,-0.1,-0.5],"max":[1,0.1,0.5]},
        {"bufferView":0,"byteOffset":12,"componentType":5126,"type":"VEC3","count":COUNT},
        {"bufferView":0,"byteOffset":24,"componentType":5126,"type":"VEC2","count":COUNT}]
    }))?;
    while !header.len().is_multiple_of(4) {
        header.push(b' ');
    }
    out.write_all(b"glTF")?;
    for n in [2, 28 + header.len() as u32 + LENGTH, header.len() as u32] {
        out.write_all(&n.to_le_bytes())?;
    }
    out.write_all(b"JSON")?;
    out.write_all(&header)?;
    out.write_all(&LENGTH.to_le_bytes())?;
    out.write_all(b"BIN\0")?;
    for j in 0..NZ {
        for i in 0..NX {
            let a = vertex(i, j);
            let b = vertex(i + 1, j);
            let c = vertex(i, j + 1);
            let d = vertex(i + 1, j + 1);
            for float in [a, c, b, b, c, d].into_iter().flatten() {
                out.write_all(&float.to_le_bytes())?;
            }
        }
    }
    out.flush()?;
    Ok(())
}
