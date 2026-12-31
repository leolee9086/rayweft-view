//! RWAS0002 模型与 RWMT0001 单材质：完整配方进入 ECS，保存与追加沿用既有原生通路。
use crate::native::{decode, decode_material_packet, decode_model_packet};
use crate::{
    archive::{Contents, Usd},
    import::ModelFormat,
    materials::{Names, Originals},
    scene::Document,
};
use anyhow::{Context, Result};
use glam::Mat4;
use rayweft_material_api::{Recipe, Settings};
use serde_json::{Value, json};
use std::sync::Arc;

fn png(pixel: [u8; 4]) -> Result<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba(pixel))
        .write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// 与写入端相同的长度前缀布局：签名、JSON 元数据、网格、图片。
fn message(magic: &[u8; 8], header: &Value, meshes: &[u8], images: &[Vec<u8>]) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(header)?;
    let mut out = magic.to_vec();
    out.extend((json.len() as u64).to_le_bytes());
    out.extend(json);
    out.extend_from_slice(meshes);
    for image in images {
        out.extend((image.len() as u64).to_le_bytes());
        out.extend(image);
    }
    Ok(out)
}

/// 一个三角形批次：材质编号、顶点数、索引数、位置、法线、UV、索引。
fn part(material: u32) -> Vec<u8> {
    let mut out = material.to_le_bytes().to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(3u32.to_le_bytes());
    out.extend(bytemuck::cast_slice::<f32, u8>(&[
        0., 0., 0., 1., 0., 0., 0., 1., 0.,
    ]));
    out.extend(bytemuck::cast_slice::<[f32; 3], u8>(&[[0., 0., 1.]; 3]));
    out.extend(bytemuck::cast_slice::<[f32; 2], u8>(&[
        [0., 0.],
        [1., 0.],
        [0., 1.],
    ]));
    out.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2]));
    out
}

fn mesh(materials: &[u32]) -> Vec<u8> {
    let mut out = (materials.len() as u32).to_le_bytes().to_vec();
    for &material in materials {
        out.extend(part(material));
    }
    out
}

fn full() -> Settings {
    Settings {
        base: [0.25, 0.5, 0.75, 0.5],
        metal: 0.9,
        rough: 0.15,
        spec: 0.7,
        normal: 0.8,
        ao: 0.6,
        emission: [0.2, 0.4, 0.8],
        intensity: 2.5,
        transmission: 0.3,
        ior: 1.7,
        thin: true,
        double: false,
        cutoff: 0.4,
        coat: 0.5,
        coat_rough: 0.25,
        repeat: [3., 4.],
        offset: [0.1, 0.2],
        degrees: 35.,
        planar: true,
        height: 0.02,
        height_refine: 2,
        height_map: true,
    }
}

fn material(
    name: &str,
    settings: &Settings,
    maps: [Option<usize>; 8],
    height_map: Option<usize>,
) -> Value {
    json!({"name": name, "settings": settings, "maps": maps, "height_map": height_map})
}

/// 两个节点共享一个网格；网格只有一个三角形批次，指向给定材质编号。
fn model_message(materials: &[Value], images: &[Vec<u8>], parts: &[u32]) -> Result<Vec<u8>> {
    let header = json!({
        "nodes": [
            {"name": "root", "matrix": Mat4::IDENTITY.to_cols_array(), "mesh": 0, "children": [1]},
            {"name": "child", "matrix": Mat4::from_translation(glam::Vec3::X).to_cols_array(), "mesh": 0},
        ],
        "roots": [0],
        "materials": materials,
        "meshes": 1,
        "images": images.len(),
    });
    message(b"RWAS0002", &header, &mesh(parts), images)
}

fn model(packet: &[u8]) -> Result<Document> {
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    decode_model_packet(packet, &textures)
}

fn rejected<T>(result: Result<T>) -> String {
    match result {
        Ok(_) => panic!("无效消息被接受"),
        Err(error) => format!("{error:#}"),
    }
}

#[test]
fn model_packet_keeps_full_materials_in_ecs() -> Result<()> {
    let images = vec![
        png([10, 20, 30, 255])?,
        png([40, 50, 60, 128])?,
        png([70, 80, 90, 255])?,
    ];
    let full = full();
    // 半透明且没有裁切阈值：沿用连续 alpha 标记，而不是把 0 当成阈值。
    let plain = Settings {
        base: [0.9, 0.8, 0.7, 0.5],
        rough: 0.42,
        ..Settings::default()
    };
    let bytes = model_message(
        &[
            material(
                "金面",
                &full,
                [Some(0), None, Some(1), None, None, None, None, Some(0)],
                Some(2),
            ),
            material("素面", &plain, [None; 8], None),
        ],
        &images,
        &[0, 1],
    )?;
    let mut doc = model(&bytes)?;
    assert_eq!(doc.images.len(), 3);
    let px: Vec<Arc<image::RgbaImage>> = (0..3)
        .map(|i| Arc::clone(doc.images[&i].pixels()))
        .collect();
    assert_eq!(
        *px[1],
        image::RgbaImage::from_pixel(1, 1, image::Rgba([40, 50, 60, 128]))
    );
    // 完整配方进入 Originals，并共享导入器解码出的像素 Arc。
    let originals = doc.world.resource::<Originals>().0.clone();
    assert_eq!(originals.len(), 2);
    let first = originals[&0].clone();
    assert_eq!(first.settings, full);
    assert!(Arc::ptr_eq(first.maps[0].as_ref().unwrap(), &px[0]));
    assert!(first.maps[1].is_none());
    assert!(Arc::ptr_eq(first.maps[2].as_ref().unwrap(), &px[1]));
    assert!(Arc::ptr_eq(first.maps[7].as_ref().unwrap(), &px[0]));
    assert!(Arc::ptr_eq(
        first.maps[0].as_ref().unwrap(),
        first.maps[7].as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(first.height_map.as_ref().unwrap(), &px[2]));
    let second = originals[&1].clone();
    assert_eq!(second.settings, plain);
    assert!(second.maps.iter().all(Option::is_none) && second.height_map.is_none());
    // 无编辑器的出图、保存和追加都读同一条 Contents 通路。
    let contents = doc.world.resource::<Contents>().clone();
    assert!(contents.enabled);
    assert_eq!(contents.items.len(), 2);
    assert_eq!(
        (contents.items[0].0, contents.items[0].1.as_str()),
        (0, "金面")
    );
    assert_eq!(contents.items[0].2.settings, full);
    assert!(Arc::ptr_eq(
        contents.items[0].2.maps[2].as_ref().unwrap(),
        &px[1]
    ));
    assert_eq!(
        (contents.items[1].0, contents.items[1].1.as_str()),
        (1, "素面")
    );
    assert_eq!(
        doc.world.resource::<Names>().0.get(&0).map(String::as_str),
        Some("金面")
    );
    assert_eq!(doc.world.resource::<crate::append::MaterialCount>().0, 2);
    let palette = doc.world.resource::<crate::native::Palette>().0.clone();
    let entry = &palette[&0];
    assert_eq!(entry.name, "金面");
    assert_eq!(entry.color, full.base);
    assert_eq!(entry.double, full.double);
    assert_eq!(entry.image, Some(0));
    assert_eq!(entry.cutoff, Some(full.cutoff));
    // 原生快照只认识底色、双面、裁切和单张贴图；完整配方不能从 Palette 还原。
    assert_ne!(entry.settings(), full);
    assert_eq!(entry.settings().metal, 0.);
    assert_eq!(entry.settings().rough, 0.8);
    assert_eq!(entry.settings().cutoff, full.cutoff);
    let plain_entry = &palette[&1];
    assert_eq!(plain_entry.cutoff, None);
    assert_eq!(plain_entry.settings().cutoff, -1.);
    assert_eq!(plain_entry.image, None);
    assert!(entry.settings().transmission == 0. && entry.settings().coat == 0.);
    let mut snap = doc.native_snapshot().context("缺少原生快照")?;
    assert_eq!(snap.materials.keys().copied().collect::<Vec<_>>(), [0, 1]);
    assert_eq!(snap.images.keys().copied().collect::<Vec<_>>(), [0]);
    assert!(snap.surfaces.is_empty());
    assert_eq!(snap.instances.len(), 2);
    let child = snap
        .instances
        .iter()
        .find(|instance| &*instance.2 == "child")
        .context("缺少子节点")?;
    let primitive = &child.0.0[0];
    assert_eq!(primitive.material, Some(0));
    assert_eq!(primitive.image, Some(0));
    assert_eq!(primitive.color, full.base);
    assert_eq!(primitive.indices, [0, 1, 2]);
    let mut target = threert_render::world::World::default();
    crate::trace::populate(&mut target, &snap)?;
    assert_eq!(target.objects.len(), 2);
    let recipes = crate::materials::freeze(&doc.world, Some(&snap))?;
    assert_eq!(recipes.len(), 2);
    assert_eq!(recipes[&0].settings, full);
    assert!(Arc::ptr_eq(recipes[&0].maps[0].as_ref().unwrap(), &px[0]));
    assert!(Arc::ptr_eq(
        recipes[&0].height_map.as_ref().unwrap(),
        &px[2]
    ));
    assert_eq!(recipes[&1].settings, plain);
    // 无编辑器的实时/无窗任务与保存导出都从 Contents 取完整配方。
    assert_eq!(crate::materials::effective(&doc.world, 0)?.settings, full);
    assert!(Arc::ptr_eq(
        crate::materials::effective(&doc.world, 0)?.maps[2]
            .as_ref()
            .unwrap(),
        &px[1]
    ));
    let listed = Contents::from_world(&doc.world, None, None)?;
    assert_eq!(
        listed
            .items
            .iter()
            .map(|(id, name, _)| (*id, name.as_str()))
            .collect::<Vec<_>>(),
        [(0, "金面"), (1, "素面")]
    );
    assert_eq!(listed.items[0].2.settings, full);
    assert!(Arc::ptr_eq(
        listed.items[0].2.height_map.as_ref().unwrap(),
        &px[2]
    ));
    assert_eq!(doc.material_names()?, ["金面", "素面"]);
    snap.surfaces.insert(0, plain.clone());
    assert_eq!(
        crate::materials::freeze(&doc.world, Some(&snap))?[&0].settings,
        plain
    );
    // 保存为 USD 后完整材质原样回来，高度图与贴图共享不变。
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("新协议.usda");
    doc.export_snapshot(None)?.save(&path)?;
    let mut reopened = Usd.open(&path)?;
    let looks = reopened.world.resource::<Contents>().items.clone();
    assert_eq!(looks.len(), 2);
    assert_eq!((looks[0].0, looks[0].1.as_str()), (0, "金面"));
    assert_eq!(looks[0].2.settings, full);
    assert_eq!(looks[0].2.maps[0].as_deref(), Some(&*px[0]));
    assert!(looks[0].2.maps[1].is_none());
    assert_eq!(looks[0].2.maps[2].as_deref(), Some(&*px[1]));
    assert_eq!(looks[0].2.maps[7].as_deref(), Some(&*px[0]));
    assert!(Arc::ptr_eq(
        looks[0].2.maps[0].as_ref().unwrap(),
        looks[0].2.maps[7].as_ref().unwrap()
    ));
    assert_eq!(looks[0].2.height_map.as_deref(), Some(&*px[2]));
    assert_eq!(looks[1].1, "素面");
    assert_eq!(looks[1].2.settings, plain);
    assert_eq!(reopened.extract()?.transforms.len(), 2);
    Ok(())
}

#[test]
fn model_packet_appends_without_touching_existing_ids() -> Result<()> {
    let settings = full();
    let first = model_message(
        &[material(
            "首件",
            &settings,
            [Some(0), None, None, None, None, None, None, None],
            None,
        )],
        &[png([1, 2, 3, 255])?],
        &[0],
    )?;
    let second = model_message(
        &[material(
            "后件",
            &settings,
            [Some(0), None, None, None, None, None, None, None],
            Some(1),
        )],
        &[png([9, 8, 7, 255])?, png([6, 5, 4, 255])?],
        &[0],
    )?;
    let mut doc = model(&first)?;
    let ids = doc.append(model(&second)?)?;
    assert_eq!(ids.len(), 2);
    assert_eq!(doc.images.len(), 3);
    // 追加时按源图片表分配新编号，HashMap 遍历顺序不属于资产协议。
    // 校验实际绑定、像素和共享关系，而不是假设哪张图片先分配。
    let palette = doc.world.resource::<crate::native::Palette>().0.clone();
    assert_eq!(palette[&0].image, Some(0));
    let base_id = palette[&1].image.context("追加模型缺少底色贴图")?;
    assert!(matches!(base_id, 1 | 2));
    let height_id = if base_id == 1 { 2 } else { 1 };
    assert_eq!(doc.images[&0].pixels().get_pixel(0, 0).0, [1, 2, 3, 255]);
    assert_eq!(
        doc.images[&base_id].pixels().get_pixel(0, 0).0,
        [9, 8, 7, 255]
    );
    assert_eq!(
        doc.images[&height_id].pixels().get_pixel(0, 0).0,
        [6, 5, 4, 255]
    );
    let originals = doc.world.resource::<Originals>().0.clone();
    assert_eq!(originals.keys().copied().collect::<Vec<_>>(), [0, 1]);
    assert_eq!(originals[&1].settings, settings);
    assert!(Arc::ptr_eq(
        originals[&1].maps[0].as_ref().unwrap(),
        doc.images[&base_id].pixels()
    ));
    assert!(Arc::ptr_eq(
        originals[&1].height_map.as_ref().unwrap(),
        doc.images[&height_id].pixels()
    ));
    let contents = doc.world.resource::<Contents>().clone();
    assert_eq!(
        contents
            .items
            .iter()
            .map(|(id, name, _)| (*id, name.as_str()))
            .collect::<Vec<_>>(),
        [(0, "首件"), (1, "后件")]
    );
    assert_eq!(palette[&1].name, "后件");
    assert_eq!(doc.world.resource::<crate::append::MaterialCount>().0, 2);
    let snap = doc.native_snapshot().context("缺少原生快照")?;
    assert_eq!(snap.instances.len(), 4);
    assert_eq!(snap.images.len(), 2);
    assert!(snap.images.contains_key(&0) && snap.images.contains_key(&base_id));
    let mut appended = snap
        .instances
        .iter()
        .filter(|instance| &*instance.2 == "child")
        .map(|instance| instance.0.0[0].material)
        .collect::<Vec<_>>();
    appended.sort();
    assert_eq!(appended, [Some(0), Some(1)]);
    let mut target = threert_render::world::World::default();
    crate::trace::populate(&mut target, &snap)?;
    assert_eq!(target.objects.len(), 4);
    // 旧协议文档追加新模型：旧材质编号与旧配方保持不变。
    let mut legacy = decode(
        &legacy()?,
        &crate::texture_plugins::Catalog::discover().snapshot()?,
    )?;
    legacy.append(model(&first)?)?;
    let originals = legacy.world.resource::<Originals>().0.clone();
    assert_eq!(originals.keys().copied().collect::<Vec<_>>(), [0, 1]);
    assert_eq!(originals[&0].settings.rough, 0.8);
    assert_eq!(originals[&1].settings, settings);
    assert_eq!(legacy.world.resource::<crate::append::MaterialCount>().0, 2);
    Ok(())
}

fn legacy() -> Result<Vec<u8>> {
    let header = serde_json::to_vec(&json!({
        "nodes": [
            {"name": "root", "matrix": Mat4::IDENTITY.to_cols_array(), "mesh": 0, "children": [1]},
            {"name": "child", "matrix": Mat4::from_translation(glam::Vec3::X).to_cols_array(), "mesh": 0},
        ],
        "materials": [{"name": "m", "double": true, "color": [1, 1, 1, 1]}],
        "images": 0,
        "meshes": 1,
    }))?;
    let mut bytes = b"RWAS0001".to_vec();
    bytes.extend((header.len() as u64).to_le_bytes());
    bytes.extend(header);
    bytes.extend(bytemuck::cast_slice::<u32, u8>(&[1, 0, 3, 3]));
    bytes.extend(bytemuck::cast_slice::<f32, u8>(&[
        0., 0., 0., 1., 0., 0., 0., 1., 0.,
    ]));
    bytes.extend([0u8; 60]);
    bytes.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2]));
    Ok(bytes)
}

#[test]
fn legacy_message_stays_compatible_with_both_entries() -> Result<()> {
    let bytes = legacy()?;
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    let old = decode(&bytes, &textures)?;
    let new = decode_model_packet(&bytes, &textures)?;
    for mut doc in [old, new] {
        let originals = doc.world.resource::<Originals>().0.clone();
        assert_eq!(originals.len(), 1);
        assert_eq!(originals[&0].settings.rough, 0.8);
        assert_eq!(originals[&0].settings.metal, 0.);
        assert_eq!(originals[&0].settings.base, [1., 1., 1., 1.]);
        assert!(originals[&0].settings.double);
        assert!(originals[&0].maps.iter().all(Option::is_none));
        assert!(!doc.world.contains_resource::<Contents>());
        assert_eq!(doc.extract()?.triangles, 2);
    }
    // 单材质入口只接受 RWMT0001；模型入口拒绝其他签名。
    assert!(rejected(decode_model_packet(b"RWMT0001", &textures)).contains("协议不匹配"));
    assert!(rejected(decode_model_packet(b"RWAS0003", &textures)).contains("协议不匹配"));
    Ok(())
}

#[test]
fn model_packet_rejects_invalid_materials_and_tails() -> Result<()> {
    let images = vec![png([1, 2, 3, 255])?];
    let settings = full();
    let good = material(
        "好",
        &settings,
        [Some(0), None, None, None, None, None, None, None],
        None,
    );
    // 贴图与高度图索引只能指向消息末尾的图片。
    let far = material(
        "远",
        &settings,
        [Some(1), None, None, None, None, None, None, None],
        None,
    );
    let far_height = material("高", &settings, [None; 8], Some(1));
    let bad = json!({
        "nodes": [{"name": "root", "matrix": Mat4::IDENTITY.to_cols_array(), "mesh": 0}],
        "roots": [0],
        "materials": [far],
        "meshes": 1,
        "images": 1,
    });
    let text = rejected(model(&message(b"RWAS0002", &bad, &mesh(&[0]), &images)?));
    assert!(text.contains("材质贴图引用无效"), "{text}");
    let bad = json!({
        "nodes": [{"name": "root", "matrix": Mat4::IDENTITY.to_cols_array(), "mesh": 0}],
        "roots": [0],
        "materials": [far_height],
        "meshes": 1,
        "images": 1,
    });
    let text = rejected(model(&message(b"RWAS0002", &bad, &mesh(&[0]), &images)?));
    assert!(text.contains("材质贴图引用无效"), "{text}");
    // 数值边界与材质编辑共用 validate：非有限与负幅度都要拒绝。
    let mut value = serde_json::to_value(&settings)?;
    value["rough"] = json!(1e39);
    let inf = json!({"name": "坏", "settings": value, "maps": [null, null, null, null, null, null, null, null], "height_map": null});
    let bad = json!({
        "nodes": [{"name": "root", "matrix": Mat4::IDENTITY.to_cols_array(), "mesh": 0}],
        "roots": [0],
        "materials": [inf],
        "meshes": 1,
        "images": 1,
    });
    let text = rejected(model(&message(b"RWAS0002", &bad, &mesh(&[0]), &images)?));
    assert!(text.contains("不是有限数值"), "{text}");
    let mut value = serde_json::to_value(&settings)?;
    value["height"] = json!(-0.5);
    let negative = json!({"name": "坏", "settings": value, "maps": [null, null, null, null, null, null, null, null], "height_map": null});
    let bad = json!({
        "nodes": [{"name": "root", "matrix": Mat4::IDENTITY.to_cols_array(), "mesh": 0}],
        "roots": [0],
        "materials": [negative],
        "meshes": 1,
        "images": 1,
    });
    let text = rejected(model(&message(b"RWAS0002", &bad, &mesh(&[0]), &images)?));
    assert!(text.contains("置换幅度不能为负"), "{text}");
    // 旧式扁平材质字段不再被接受；网格只能引用已有材质。
    let flat = json!({
        "nodes": [{"name": "root", "matrix": Mat4::IDENTITY.to_cols_array(), "mesh": 0}],
        "roots": [0],
        "materials": [{"name": "旧", "color": [1, 1, 1, 1], "double": true}],
        "meshes": 1,
        "images": 1,
    });
    assert!(model(&message(b"RWAS0002", &flat, &mesh(&[0]), &images)?).is_err());
    let text = rejected(model(&model_message(
        std::slice::from_ref(&good),
        &images,
        &[1],
    )?));
    assert!(text.contains("材质越界"), "{text}");
    // 节点、网格与根表沿用原生约束。
    let empty =
        json!({"nodes": [], "roots": [0], "materials": [good.clone()], "meshes": 0, "images": 1});
    let text = rejected(model(&message(b"RWAS0002", &empty, &[], &images)?));
    assert!(text.contains("无效节点或网格数量"), "{text}");
    let header = json!({
        "nodes": [{"name": "root", "matrix": Mat4::IDENTITY.to_cols_array(), "mesh": 0}],
        "roots": [],
        "materials": [good.clone()],
        "meshes": 1,
        "images": 1,
    });
    let text = rejected(model(&message(b"RWAS0002", &header, &mesh(&[0]), &images)?));
    assert!(text.contains("根节点为空"), "{text}");
    // 尾部多余字节与截断都必须拒绝。
    let mut packet = model_message(&[good], &images, &[0])?;
    packet.push(0);
    assert!(rejected(model(&packet)).contains("资产尾部包含意外数据"));
    let packet = model_message(&[material("好", &settings, [None; 8], None)], &images, &[0])?;
    assert!(model(&packet[..packet.len() - 1]).is_err());
    Ok(())
}

#[test]
fn material_packet_returns_full_recipe() -> Result<()> {
    let images = vec![png([10, 20, 30, 255])?, png([40, 50, 60, 128])?];
    let settings = full();
    let header = json!({
        "nodes": [],
        "roots": [],
        "materials": [material(
            "单材质",
            &settings,
            [Some(0), None, Some(1), None, None, None, None, Some(0)],
            Some(1),
        )],
        "meshes": 0,
        "images": 2,
    });
    let bytes = message(b"RWMT0001", &header, &[], &images)?;
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    let recipe: Recipe = decode_material_packet(&bytes, &textures)?;
    assert_eq!(recipe.settings, settings);
    assert!(recipe.maps[1].is_none());
    assert_eq!(
        recipe.maps[0].as_deref(),
        Some(&image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([10, 20, 30, 255])
        ))
    );
    assert_eq!(
        recipe.maps[2].as_deref(),
        Some(&image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([40, 50, 60, 128])
        ))
    );
    // 同一图片被多个槽引用时共享同一份像素。
    assert!(Arc::ptr_eq(
        recipe.maps[0].as_ref().unwrap(),
        recipe.maps[7].as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        recipe.maps[2].as_ref().unwrap(),
        recipe.height_map.as_ref().unwrap()
    ));
    // 省略节点与网格字段的单材质消息同样有效。
    let header = json!({
        "materials": [material("仅材质", &settings, [None; 8], None)],
        "images": 0,
    });
    let recipe = decode_material_packet(&message(b"RWMT0001", &header, &[], &[])?, &textures)?;
    assert_eq!(recipe.settings, settings);
    assert!(recipe.maps.iter().all(Option::is_none) && recipe.height_map.is_none());
    Ok(())
}

#[test]
fn material_packet_rejects_nodes_meshes_and_bad_references() -> Result<()> {
    let images = vec![png([1, 2, 3, 255])?];
    let settings = full();
    let good = material(
        "好",
        &settings,
        [Some(0), None, None, None, None, None, None, None],
        None,
    );
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    let single = |header: Value, meshes: &[u8], images: &[Vec<u8>]| -> Result<Vec<u8>> {
        message(b"RWMT0001", &header, meshes, images)
    };
    let text = rejected(decode_material_packet(
        &single(
            json!({
                "nodes": [{"name": "root", "matrix": Mat4::IDENTITY.to_cols_array()}],
                "roots": [],
                "materials": [good.clone()],
                "meshes": 0,
                "images": 1,
            }),
            &[],
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("不能包含节点"), "{text}");
    let text = rejected(decode_material_packet(
        &single(
            json!({
                "nodes": [],
                "roots": [0],
                "materials": [good.clone()],
                "meshes": 0,
                "images": 1,
            }),
            &[],
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("不能包含根节点"), "{text}");
    let text = rejected(decode_material_packet(
        &single(
            json!({
                "nodes": [],
                "roots": [],
                "materials": [good.clone()],
                "meshes": 1,
                "images": 1,
            }),
            &mesh(&[0]),
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("不能包含网格"), "{text}");
    let text = rejected(decode_material_packet(
        &single(
            json!({
                "nodes": [],
                "roots": [],
                "materials": [good.clone(), good.clone()],
                "meshes": 0,
                "images": 1,
            }),
            &[],
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("恰好包含一个材质"), "{text}");
    let text = rejected(decode_material_packet(
        &single(
            json!({"nodes": [], "roots": [], "materials": [], "meshes": 0, "images": 1}),
            &[],
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("恰好包含一个材质"), "{text}");
    let text = rejected(decode_material_packet(
        &single(
            json!({
                "nodes": [],
                "roots": [],
                "materials": [material("远", &settings, [None, Some(1), None, None, None, None, None, None], None)],
                "meshes": 0,
                "images": 1,
            }),
            &[],
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("材质贴图引用无效"), "{text}");
    let text = rejected(decode_material_packet(
        &single(
            json!({
                "nodes": [],
                "roots": [],
                "materials": [material("高", &settings, [None; 8], Some(1))],
                "meshes": 0,
                "images": 1,
            }),
            &[],
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("材质贴图引用无效"), "{text}");
    let mut value = serde_json::to_value(&settings)?;
    value["ior"] = json!(1e39);
    let text = rejected(decode_material_packet(
        &single(
            json!({
                "nodes": [],
                "roots": [],
                "materials": [{"name": "坏", "settings": value, "maps": [null, null, null, null, null, null, null, null], "height_map": null}],
                "meshes": 0,
                "images": 1,
            }),
            &[],
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("不是有限数值"), "{text}");
    // 材质项只接受约定的四个字段。
    let text = rejected(decode_material_packet(
        &single(
            json!({
                "nodes": [],
                "roots": [],
                "materials": [{"name": "旧", "settings": settings, "maps": [null, null, null, null, null, null, null, null], "height_map": null, "color": [1, 1, 1, 1]}],
                "meshes": 0,
                "images": 1,
            }),
            &[],
            &images,
        )?,
        &textures,
    ));
    assert!(text.contains("unknown field"), "{text}");
    // 尾部数据、错误签名与模型消息都要拒绝。
    let mut packet = single(
        json!({"nodes": [], "roots": [], "materials": [good.clone()], "meshes": 0, "images": 1}),
        &[],
        &images,
    )?;
    packet.push(7);
    assert!(rejected(decode_material_packet(&packet, &textures)).contains("资产尾部包含意外数据"));
    let packet = single(
        json!({"nodes": [], "roots": [], "materials": [good.clone()], "meshes": 0, "images": 1}),
        &[],
        &images,
    )?;
    assert!(decode_material_packet(&packet[..packet.len() - 1], &textures).is_err());
    assert!(rejected(decode_material_packet(b"RWAS0002", &textures)).contains("协议不匹配"));
    assert!(rejected(decode_material_packet(b"RWAS0001", &textures)).contains("协议不匹配"));
    let model_bytes = model_message(&[good], &images, &[0])?;
    assert!(rejected(decode_material_packet(&model_bytes, &textures)).contains("协议不匹配"));
    Ok(())
}
