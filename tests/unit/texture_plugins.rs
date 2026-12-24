use super::*;
use serde_json::json;
#[test]
fn dds_extension_resolves_before_png() -> Result<()> {
    let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let dir = root.path();
    let plugin = inventory::iter::<Plugin>
        .into_iter()
        .find(|p| p.id == "MSFT_texture_dds")
        .unwrap();
    let catalog = Catalog {
        plugins: vec![plugin],
        state: Default::default(),
        saving: Default::default(),
        file: Some(dir.join("settings.json")),
    };
    // DXT1 单一红色块，外部备用 PNG 故意不存在。
    let mut header = [0u32; 32];
    header[0] = u32::from_le_bytes(*b"DDS ");
    header[1] = 124;
    header[2] = 0x81007;
    header[3] = 4;
    header[4] = 4;
    header[5] = 8;
    header[19] = 32;
    header[20] = 4;
    header[21] = u32::from_le_bytes(*b"DXT1");
    header[27] = 0x1000;
    let mut bytes = bytemuck::cast_slice::<_, u8>(&header).to_vec();
    bytes.extend([0, 248, 0, 0, 0, 0, 0, 0]);
    assert!((plugin.decode)(&bytes[..130]).is_err());
    std::fs::write(dir.join("albedo.dds"), &bytes)?;
    let mut bin = bytemuck::cast_slice::<f32, u8>(&[
        0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 1.,
    ])
    .to_vec();
    std::fs::write(dir.join("g.bin"), &bin)?;
    let mut doc = json!({"asset":{"version":"2.0"},"extensionsUsed":[plugin.id],"extensionsRequired":[plugin.id],"buffers":[{"byteLength":60,"uri":"g.bin"}],"bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":24}],"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]},{"bufferView":1,"componentType":5126,"type":"VEC2","count":3}],"images":[{"uri":"absent.png"},{"uri":"albedo.dds"}],"textures":[{"source":0,"extensions":{"MSFT_texture_dds":{"source":1}}}],"materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],"meshes":[{"primitives":[{"material":0,"attributes":{"POSITION":0,"TEXCOORD_0":1}}]}],"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}]});
    let path = dir.join("a.gltf");
    std::fs::write(&path, serde_json::to_vec(&doc)?)?;
    let original = crate::formats::open_scene(&path, &catalog.snapshot()?)?;
    assert!(catalog.active(plugin.id));
    let rgba = original.images[&0].pixels();
    assert_eq!(rgba.dimensions(), (4, 4));
    assert_eq!(rgba[(0, 0)].0, [255, 0, 0, 255]);
    catalog.set_enabled(plugin.id, false)?;
    assert!(
        crate::formats::open_scene(&path, &catalog.snapshot()?)
            .err()
            .unwrap()
            .to_string()
            .contains("已禁用")
    );
    catalog.set_enabled(plugin.id, true)?;
    bin.extend(&bytes);
    doc["buffers"] = json!([{"byteLength":bin.len()}]);
    doc["bufferViews"]
        .as_array_mut()
        .unwrap()
        .push(json!({"buffer":0,"byteOffset":60,"byteLength":bytes.len()}));
    doc["images"][1] = json!({"mimeType":"image/vnd-ms.dds","bufferView":2});
    let glb = dir.join("b.glb");
    std::fs::write(&glb, crate::fbx::pack(doc, bin)?)?;
    let embedded = crate::formats::open_scene(&glb, &catalog.snapshot()?)?;
    assert_eq!(embedded.images[&0].pixels(), rgba);
    Ok(())
}
