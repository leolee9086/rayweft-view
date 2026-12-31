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
        sun_kelvin: Some(5200.25),
        environment_kelvin: Some(9100.5),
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

/// 与 `trace.rs` 同句柄的环境主光（对象 3）。`apply` 只改世界数据，不需要显卡。
fn key_world() -> World {
    let mut world = World::default();
    let key = threert_render::desc::Light::Directional {
        color: SUN_COLOR,
        intensity: 2.5,
        angular_diameter: 12.,
        cast_shadow: true,
        volumetric_scattering: 1.,
        specular_scale: 1.,
    };
    world
        .set_object(
            3,
            "Key".into(),
            None,
            threert_render::world::Kind::Light(key),
            true,
            false,
        )
        .unwrap();
    world
}

fn key_color(world: &World) -> [f32; 3] {
    match &world.objects.get(&3).expect("环境主光").kind {
        threert_render::world::Kind::Light(threert_render::desc::Light::Directional {
            color,
            ..
        }) => *color,
        _ => panic!("环境主光不是方向光"),
    }
}

fn studio_colors(world: &World) -> [[f32; 3]; 3] {
    match &world.environment.sky {
        Sky::Gradient {
            zenith,
            horizon,
            ground,
            ..
        } => [*zenith, *horizon, *ground],
        _ => panic!("内置影棚不是解析渐变天球"),
    }
}

fn sky_pixels(world: &World) -> &[[f32; 4]] {
    let Sky::Hdri { texture, .. } = &world.environment.sky else {
        panic!("不是 HDR 天球");
    };
    match &world.textures.get(texture).expect("天球纹理").source {
        TextureSource::HdrPixels { rgba, .. } => rgba,
        _ => panic!("天球不是线性像素"),
    }
}

#[test]
fn kelvin_tint_is_neutral_at_6500_and_warmer_below_it() {
    assert_eq!(
        kelvin_tint(NEUTRAL_KELVIN),
        [1.; 3],
        "6500 K 必须是无偏色白点"
    );
    assert_eq!(kelvin_tint(ENVIRONMENT_KELVIN_PRESET), [1.; 3]);
    let warm = kelvin_tint(SUN_KELVIN_PRESET);
    assert!(warm[0] > 1. && warm[2] < 1., "5500 K 应偏暖：{warm:?}");
    let cool = kelvin_tint(9000.);
    assert!(cool[0] < 1. && cool[2] > 1., "9000 K 应偏冷：{cool:?}");
    // 沿普朗克轨迹单调：温度升高，红增益下降、蓝增益上升。
    let mut last = kelvin_tint(KELVIN_MIN);
    for k in [1500., 3000., 5500., 6500., 9000., 12000., KELVIN_MAX] {
        let now = kelvin_tint(k);
        assert!(
            now[0] <= last[0] && now[2] >= last[2],
            "{k} K: {now:?} 接在 {last:?} 后"
        );
        last = now;
    }
    for k in [KELVIN_MIN, NEUTRAL_KELVIN, KELVIN_MAX] {
        assert!(kelvin_tint(k).into_iter().all(f32::is_finite), "{k} K");
    }
}

#[test]
fn kelvin_fields_validate_reset_and_default_to_the_legacy_colors() {
    let mut l = Lighting::studio();
    assert_eq!((l.sun_kelvin, l.environment_kelvin), (None, None));
    assert_eq!(l.sun_color(), SUN_COLOR, "None 保留旧版主光原色");
    assert!(l.validate().is_ok());
    for k in [KELVIN_MIN, SUN_KELVIN_PRESET, NEUTRAL_KELVIN, KELVIN_MAX] {
        l.sun_kelvin = Some(k);
        l.environment_kelvin = Some(k);
        assert!(l.validate().is_ok(), "{k} K 应在范围内");
    }
    // 越界和非有限值都报错，不静默夹成另一种光照。
    for bad in [999., 15001., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        l.sun_kelvin = Some(bad);
        l.environment_kelvin = None;
        let err = l.validate().unwrap_err().to_string();
        assert!(err.contains("太阳色温"), "{bad}: {err}");
        l.sun_kelvin = None;
        l.environment_kelvin = Some(bad);
        let err = l.validate().unwrap_err().to_string();
        assert!(err.contains("环境色温"), "{bad}: {err}");
    }
    // 复位回到原色，而不是回到某个色温。
    l.sun_kelvin = Some(3000.);
    l.environment_kelvin = Some(9000.);
    let reset = l.reset();
    assert_eq!((reset.sun_kelvin, reset.environment_kelvin), (None, None));
    assert!(reset == Lighting::studio());
    // 主光：6500 K 与旧版原色一致，5500 K 更暖，9000 K 更冷。
    l.sun_kelvin = Some(NEUTRAL_KELVIN);
    assert_eq!(l.sun_color(), SUN_COLOR);
    l.sun_kelvin = Some(SUN_KELVIN_PRESET);
    let warm = l.sun_color();
    assert!(warm[0] > SUN_COLOR[0] && warm[2] < SUN_COLOR[2], "{warm:?}");
    l.sun_kelvin = Some(9000.);
    let cool = l.sun_color();
    assert!(cool[0] < SUN_COLOR[0] && cool[2] > SUN_COLOR[2], "{cool:?}");
}

#[test]
fn studio_sky_and_sun_light_follow_their_own_kelvin() -> Result<()> {
    let mut world = key_world();
    let mut l = Lighting::studio();
    l.apply(&mut world)?;
    let base = studio_colors(&world);
    assert_eq!(base, [ZENITH, HORIZON, GROUND], "None 保留旧版影棚原色");
    assert_eq!(key_color(&world), SUN_COLOR, "None 保留旧版主光原色");
    // 只开环境色温：解析天球乘增益，主光不动。
    l.environment_kelvin = Some(3000.);
    l.apply(&mut world)?;
    let tint = kelvin_tint(3000.);
    for (before, after) in base.iter().zip(studio_colors(&world)) {
        for i in 0..3 {
            assert!(
                (after[i] - before[i] * tint[i]).abs() < 1e-6,
                "{before:?} → {after:?}"
            );
        }
    }
    assert_eq!(key_color(&world), SUN_COLOR, "环境色温不动主光");
    // 只开太阳色温：主光乘增益，天球回到原色。
    l.environment_kelvin = None;
    l.sun_kelvin = Some(3000.);
    l.apply(&mut world)?;
    assert_eq!(studio_colors(&world), base, "太阳色温不动天球");
    let sun = key_color(&world);
    for i in 0..3 {
        assert!((sun[i] - SUN_COLOR[i] * tint[i]).abs() < 1e-6, "{sun:?}");
    }
    // 6500 K 是白点：两个开关都回到旧版原色。
    l.sun_kelvin = Some(NEUTRAL_KELVIN);
    l.environment_kelvin = Some(NEUTRAL_KELVIN);
    l.apply(&mut world)?;
    assert_eq!(studio_colors(&world), base);
    assert_eq!(key_color(&world), SUN_COLOR);
    Ok(())
}

#[test]
fn hdr_sky_kelvin_tints_a_copy_never_the_source_and_never_accumulates() -> Result<()> {
    let map = Panorama {
        name: "色温测试".into(),
        width: 2,
        height: 1,
        rgba: Arc::new(vec![[60_000., 30_000., 65_504., 1.], [0.25, 0.5, 1., 1.]]),
    };
    let source = map.rgba.as_ref().clone();
    let mut world = key_world();
    let mut l = Lighting::new(map.clone());
    let before = TINT_COMPUTED.load(std::sync::atomic::Ordering::Relaxed);

    l.environment_kelvin = Some(2700.);
    l.apply(&mut world)?;
    let tint = kelvin_tint(2700.);
    let tinted: Vec<[f32; 4]> = sky_pixels(&world).to_vec();
    assert_eq!(tinted.len(), source.len());
    for (p, q) in source.iter().zip(&tinted) {
        for i in 0..3 {
            assert_eq!(q[i], (p[i] * tint[i]).min(HDR_MAX), "{p:?} → {q:?}");
        }
        assert_eq!(q[3], p[3]);
    }
    assert_eq!(tinted[0][0], HDR_MAX, "暖色高光夹到半精度上限，不能溢出");
    assert!(
        tinted
            .iter()
            .all(|p| p[..3].iter().all(|v| v.is_finite() && *v <= HDR_MAX))
    );
    assert_eq!(map.rgba.as_slice(), source.as_slice(), "原始像素必须不变");
    assert_eq!(
        TINT_COMPUTED.load(std::sync::atomic::Ordering::Relaxed),
        before + 1
    );

    // 同一色温再提交：不重算副本，结果相同（不累积）。
    l.apply(&mut world)?;
    assert_eq!(sky_pixels(&world), tinted.as_slice());
    assert_eq!(
        TINT_COMPUTED.load(std::sync::atomic::Ordering::Relaxed),
        before + 1
    );
    // 拖动无关控件（亮度、旋转、主光倍率）不重算大图。
    l.ev = 2.;
    l.yaw = 30.;
    l.key = 4.;
    l.apply(&mut world)?;
    assert_eq!(
        TINT_COMPUTED.load(std::sync::atomic::Ordering::Relaxed),
        before + 1
    );
    // 换色温：始终从原始像素乘一次，而不是在上一次的副本上再乘。
    l.environment_kelvin = Some(9000.);
    l.apply(&mut world)?;
    let cool = kelvin_tint(9000.);
    for (p, q) in source.iter().zip(sky_pixels(&world)) {
        for i in 0..3 {
            assert_eq!(q[i], (p[i] * cool[i]).min(HDR_MAX), "{p:?} → {q:?}");
        }
    }
    // 6500 K 白点与 None 都回到原始像素。
    l.environment_kelvin = Some(NEUTRAL_KELVIN);
    l.apply(&mut world)?;
    assert_eq!(sky_pixels(&world), source.as_slice());
    l.environment_kelvin = None;
    l.apply(&mut world)?;
    assert_eq!(sky_pixels(&world), source.as_slice());
    assert_eq!(
        TINT_COMPUTED.load(std::sync::atomic::Ordering::Relaxed),
        before + 2,
        "只有两个非白点色温各算一次"
    );
    Ok(())
}

#[test]
fn usdlux_color_temperature_round_trips_and_legacy_archives_stay_original() -> Result<()> {
    let d = tempfile::tempdir_in("target")?;
    let mut doc = Usd.open(Path::new(MODEL))?;
    let sky = fixture(d.path())?;
    doc.world.insert_resource(sky.clone());
    let path = d.path().join("色温.usda");
    doc.export_snapshot(None)?.save(&path)?;
    let text = fs::read_to_string(&path)?;
    // 环境色温写在 DomeLight，太阳色温写在 DistantLight，都是 UsdLux 标准输入。
    assert!(
        text.contains("def DomeLight \"RayweftEnvironment\""),
        "{text}"
    );
    assert!(text.contains("def DistantLight \"RayweftSun\""), "{text}");
    assert!(text.contains("bool inputs:enableColorTemperature = true"));
    assert!(
        text.contains("float inputs:colorTemperature = 9100.5"),
        "{text}"
    );
    assert!(
        text.contains("float inputs:colorTemperature = 5200.25"),
        "{text}"
    );
    assert!(text.contains("float inputs:angle = 0.523456"), "{text}");
    let restored = Usd.open(&path)?;
    let current = restored.world.resource::<Lighting>();
    assert_eq!(current.sun_kelvin, sky.sun_kelvin);
    assert_eq!(current.environment_kelvin, sky.environment_kelvin);

    // 旧档（没有色温属性）与旧版写出的文本相同，读回 None 即旧版原色。
    let mut legacy = Usd.open(Path::new(MODEL))?;
    let mut plain = sky.clone();
    plain.sun_kelvin = None;
    plain.environment_kelvin = None;
    legacy.world.insert_resource(plain);
    let old = d.path().join("旧档.usda");
    legacy.export_snapshot(None)?.save(&old)?;
    let old_text = fs::read_to_string(&old)?;
    assert!(!old_text.contains("enableColorTemperature"), "{old_text}");
    assert!(!old_text.contains("DistantLight"), "{old_text}");
    let read = Usd.open(&old)?;
    let restored = read.world.resource::<Lighting>();
    assert_eq!(
        (restored.sun_kelvin, restored.environment_kelvin),
        (None, None)
    );

    // 越界色温与缺少数值的开启开关都不能静默接受。
    let bad = d.path().join("坏色温.usda");
    fs::write(
        &bad,
        text.replace(
            "float inputs:colorTemperature = 9100.5",
            "float inputs:colorTemperature = 99",
        ),
    )?;
    let err = Usd.open(&bad).err().expect("越界色温不能静默夹取");
    assert!(format!("{err:#}").contains("环境色温"), "{err:#}");
    fs::write(
        &bad,
        text.replace(
            "float inputs:colorTemperature = 5200.25",
            "float inputs:colorTemperature = 99",
        ),
    )?;
    let err = Usd.open(&bad).err().expect("越界色温不能静默夹取");
    assert!(format!("{err:#}").contains("太阳色温"), "{err:#}");
    fs::write(
        &bad,
        text.replace(" float inputs:colorTemperature = 9100.5\n", ""),
    )?;
    let err = Usd.open(&bad).err().expect("开启色温却没有数值不能接受");
    assert!(format!("{err:#}").contains("环境数值缺失或无效"), "{err:#}");
    Ok(())
}

#[test]
fn kelvin_edits_stay_out_of_the_undo_history() -> Result<()> {
    let mut doc = Usd.open(Path::new(MODEL))?;
    doc.world
        .insert_resource(fixture(tempfile::tempdir_in("target")?.path())?);
    // 色温属于环境资源，不是实体编辑：没有任何可撤销的一步。
    assert!(crate::transforms::Transforms.undo(&mut doc.world).is_err());
    Ok(())
}
