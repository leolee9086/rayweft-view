//! 只使用动态生成的线性像素。换文档、换目录后不可依赖路径仍在或窗口缓存命中。
use super::*;
use crate::{archive::Usd, import::ModelFormat, scene::Geometry};
use std::fs;

const MODEL: &str = "examples/section-demo.usda";

fn fixture(dir: &Path) -> Result<Lighting> {
    let original = dir.join("西窗 高光.exr");
    image::Rgb32FImage::from_fn(17, 8, |x, y| {
        image::Rgb([
            0.003_111 * x as f32,
            1.031_257 + y as f32,
            if x == 2 && y == 5 { 63871.25 } else { 2.5 },
        ])
    })
    .save(&original)?;
    let map = Panorama::load(&original)?;
    fs::remove_file(original)?;
    Ok(Lighting {
        map,
        yaw: 312.125,
        ev: -2.25,
        background_ev: 3.125,
        visible: false,
        key: 3.75,
        azimuth: 93.5,
        elevation: 26.25,
        diameter: 0.523_456,
        linked: false,
    })
}

#[test]
fn four_formats_restore_linear_environment_without_material_or_selection_leaks() -> Result<()> {
    let d = tempfile::tempdir_in("target")?;
    let mut doc = Usd.open(Path::new(MODEL))?;
    assert!(!doc.world.contains_resource::<Lighting>());
    let sky = fixture(d.path())?;
    doc.world.insert_resource(sky.clone());
    let shot = doc.export_snapshot(None)?;
    let expected = shot.summary();
    let mesh = doc
        .world
        .query_filtered::<bevy_ecs::entity::Entity, bevy_ecs::query::With<Geometry>>()
        .iter(&doc.world)
        .next()
        .unwrap();
    assert!(doc.export_selection(&[mesh])?.summary()["environment"].is_null());
    assert!(doc.export_snapshot(Some(0))?.summary()["environment"].is_null());
    doc.world.resource_mut::<Lighting>().yaw = 0.;
    drop(doc);
    for ext in ["usd", "usda", "usdc", "usdz"] {
        let path = d.path().join(format!("带太阳.{ext}"));
        shot.save(&path)?;
        let mut restored = Usd.open(&path)?;
        let current = restored.world.resource::<Lighting>();
        assert_eq!(
            current.map.rgba.as_slice(),
            sky.map.rgba.as_slice(),
            "{ext}"
        );
        assert_eq!(current.map.rgba[5 * 17 + 2][2], 63871.25);
        let actual = restored.export_snapshot(None)?.summary();
        for key in [
            "environment",
            "views",
            "clip_volumes",
            "materials",
            "instances",
        ] {
            assert_eq!(actual[key], expected[key], "{ext}: {key}");
        }
    }
    Ok(())
}

#[test]
fn broken_environment_is_not_replaced_with_studio() -> Result<()> {
    let d = tempfile::tempdir_in("target")?;
    let mut doc = Usd.open(Path::new(MODEL))?;
    doc.world.insert_resource(fixture(d.path())?);
    let path = d.path().join("external.usda");
    doc.export_snapshot(None)?.save(&path)?;
    let text = fs::read_to_string(&path)?;
    let asset = text
        .split('@')
        .find(|v| v.ends_with("/environment.exr"))
        .unwrap();
    let fail = |expected: &str| {
        let err = Usd.open(&path).err().expect("不能静默回退影棚");
        assert!(format!("{err:#}").contains(expected), "{err:#}");
    };
    fs::write(
        &path,
        text.replace("rayweft:sunPower = 3.75", "rayweft:sunPower = 99"),
    )?;
    fail("主光倍率");
    fs::write(
        &path,
        text.replace("inputs:texture:file", "inputs:texture:lost"),
    )?;
    fail("环境贴图引用");
    fs::write(&path, &text)?;
    let image = d.path().join(asset);
    fs::write(&image, b"broken")?;
    fail("解码场景环境贴图");
    fs::remove_file(image)?;
    fail("读取场景环境贴图");
    Ok(())
}
