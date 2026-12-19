use super::*;
use glam::Mat4;
use serde_json::json;
fn glb() -> Result<Document> {
    let bytes = bytemuck::cast_slice::<f32, u8>(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]).to_vec();
    let desc = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteLength":36}],
"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"nodes":[{"mesh":0,"children":[1]},{"mesh":0}],"scenes":[{"nodes":[0]}]});
    Document::parse(&crate::fbx::pack(desc, bytes)?)
}
fn native() -> Result<Document> {
    let h = serde_json::to_vec(
        &json!({"nodes":[{"name":"native","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0}],"materials":[{"name":"white","double":true,"color":[1,1,1,1]}],"images":0,"meshes":1}),
    )?;
    let mut data = b"RWAS0001".to_vec();
    data.extend((h.len() as u64).to_le_bytes());
    data.extend(h);
    data.extend(bytemuck::cast_slice::<u32, u8>(&[1, 0, 3, 3]));
    data.extend(bytemuck::cast_slice::<f32, u8>(&[
        0., 0., 0., 1., 0., 0., 0., 1., 0.,
    ]));
    data.extend([0u8; 60]);
    data.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2]));
    crate::native::from_parts(&data, vec![])
}
#[test]
fn save_without_renderer_preserves_mixed_materials() -> Result<()> {
    use crate::{
        archive::{Contents, Usd},
        import::ModelFormat,
    };
    let mut bin = bytemuck::cast_slice::<f32, u8>(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]).to_vec();
    let mut png = std::io::Cursor::new(Vec::new());
    let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 28, 57, 255]));
    image.write_to(&mut png, image::ImageFormat::Png)?;
    bin.extend(png.into_inner());
    let desc = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":bin.len()}],
        "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":bin.len()-36}],
        "images":[{"bufferView":1,"mimeType":"image/png"}],"textures":[{"source":0}],
        "materials":[{"name":"玻璃样板","doubleSided":true,"emissiveFactor":[0.2,0.5,1.0],"emissiveTexture":{"index":0},
            "pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicFactor":0.25,"roughnessFactor":0.7}}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}]});
    let mut doc = Document::parse(&crate::fbx::pack(desc, bin)?)?;
    doc.append(native()?)?;
    doc.append(glb()?)?;
    assert!(!doc.world.contains_resource::<crate::materials::Layer>());
    let dir = tempfile::tempdir()?;
    for i in 0..2 {
        let path = dir.path().join(format!("无光追-{i}.usdc"));
        doc.export_snapshot(None)?.save(&path)?;
        doc = Usd.open(&path)?;
        let looks = &doc.world.resource::<Contents>().items;
        assert_eq!(looks.len(), 3);
        let r = &looks.iter().find(|(_, n, _)| n == "玻璃样板").unwrap().2;
        assert_eq!(r.settings.emission, [0.2, 0.5, 1.]);
        assert_eq!(r.settings.intensity, 1.);
        assert_eq!(r.settings.metal, 0.25);
        assert_eq!(r.settings.rough, 0.7);
        assert!(r.settings.double);
        assert_eq!(r.maps[0].as_deref(), Some(&image));
        assert_eq!(r.maps[4], r.maps[0]);
        assert!(
            looks
                .iter()
                .any(|(_, n, r)| n == "white" && r.settings.rough == 0.8)
        );
        assert_eq!(doc.extract()?.transforms.len(), 4);
    }
    Ok(())
}
#[test]
fn mixed_assets_preserve_defaults_and_instances() -> Result<()> {
    let mut doc = glb()?;
    let world = doc.world.id();
    let old = doc.extract()?.entities[0];
    doc.append(native()?)?;
    let ids = doc.append(glb()?)?;
    doc.append(native()?)?;
    assert_eq!(world, doc.world.id());
    assert_eq!(
        doc.world.get::<Geometry>(old).unwrap().0[0].material,
        Some(0)
    );
    let child = *ids
        .values()
        .find(|&&e| doc.world.get::<Node>(e).unwrap().parent.is_some())
        .unwrap();
    let parent = doc.world.get::<Node>(child).unwrap().parent.unwrap();
    let g = &doc.world.get::<Geometry>(child).unwrap().0;
    assert!(Arc::ptr_eq(
        g,
        &doc.world.get::<Geometry>(parent).unwrap().0
    ));
    assert_eq!(g[0].material, Some(2));
    let s = doc.native_snapshot().unwrap();
    assert_eq!(s.instances.len(), 6);
    assert_eq!(s.materials.keys().copied().collect::<Vec<_>>(), [1, 3]);
    assert_eq!(s.libraries.0[1].material_base, 2);
    let mut target = threert_render::world::World::default();
    crate::trace::populate(&mut target, &s)?;
    assert_eq!(target.objects.len(), 6);
    let mut bad = glb()?;
    bad.world.resource_mut::<MaterialCount>().0 = 0;
    assert!(doc.append(bad).is_err());
    assert_eq!(doc.extract()?.triangles, 6);
    Ok(())
}
