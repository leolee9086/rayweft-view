use super::*;
#[test]
fn rolled_pose_navigation() {
    let q =
        Quat::from_rotation_y(0.4) * Quat::from_rotation_x(1.5707964) * Quat::from_rotation_z(0.9);
    let eye = Vec3::new(1., 2., 3.);
    let mut cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .with_pose(eye, q, 2.)
        .unwrap();
    assert_eq!(cam.eye(), eye);
    assert!(
        cam.world_matrix()
            .abs_diff_eq(Mat4::from_rotation_translation(q, eye), 1e-5)
    );
    cam.pan(23., 5., 600.);
    cam.zoom(1.);
    assert!(cam.rotation().abs_diff_eq(q, 1e-5));
    let center = cam.target;
    cam.rotate(5., -3.);
    assert_eq!(center, cam.target);
    assert!((cam.eye().distance(center) - cam.distance()).abs() < 1e-5);
    assert!(
        cam.with_pose(eye, Quat::from_xyzw(0., 0., 0., 0.), 2.)
            .is_err()
    );
}
#[test]
fn clip_plane_survives_refit_and_is_not_a_sphere() -> anyhow::Result<()> {
    let base = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.);
    assert_eq!(base.near_clip(), Orbit::NEAR);
    for bad in [
        0.,
        -1.,
        Orbit::NEAR / 2.,
        Orbit::USD_FAR,
        f32::NAN,
        f32::INFINITY,
    ] {
        assert!(base.with_near_clip(bad).is_err());
    }
    assert!(base.with_near_clip(Orbit::USD_FAR.next_down()).is_ok());
    let cam = base.with_near_clip(2.)?.look_at(Vec3::ZERO, Vec3::NEG_Z)?;
    assert_eq!(cam.refit(Vec3::ZERO, Vec3::ONE, 2.).near_clip(), 2.);
    for x in [0., 0.65] {
        let d = Vec3::new(x, 0., -1.).normalize();
        let p = d * cam.ray_min(d).unwrap();
        let depth = |point| cam.projection(2.).project_point3(point).z;
        assert!((depth(p) - 1.).abs() < 1e-6);
        assert!(depth(p * 0.999) > 1. && depth(p * 1.001) < 1.);
    }
    assert!(cam.ray_min(Vec3::X).is_none());
    Ok(())
}

#[test]
fn frame_args_roundtrip_after_navigation() {
    let mut cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
    cam.rotate(13., -47.);
    cam.pan(8., 2., 600.);
    cam.zoom(3.);
    let args = cam.frame_args([901, 600]);
    let words: Vec<_> = args.split_whitespace().collect();
    let point = |i: usize| Vec3::from_array(std::array::from_fn(|j| words[i + j].parse().unwrap()));
    let restored = cam.look_at(point(1), point(5)).unwrap();
    assert!(cam.eye().distance(restored.eye()) < 1e-5);
    assert_eq!(cam.target, restored.target);
    assert!(args.ends_with("--width 901 --height 600"));
}

#[test]
fn frame_args_carry_non_default_exposure_in_both_pose_forms() -> anyhow::Result<()> {
    let exposure = Exposure {
        mode: ExposureMode::Physical,
        aperture: 2.8,
        shutter_seconds: 1. / 60.,
        iso: 400.,
        compensation: -0.75,
        ..Exposure::default()
    };
    // 传统 yaw/pitch 导航得到 --eye + --target。
    let mut target = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
    target.rotate(13., -47.);
    target.pan(8., 2., 600.);
    target.zoom(3.);
    let target = target.with_exposure(exposure)?;
    // 实体位姿得到 --eye + --orientation + --orbit-distance。
    let posed = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5)
        .with_pose(Vec3::new(1., 2., 3.), Quat::from_rotation_z(0.6), 2.)?
        .with_exposure(exposure)?;
    for (cam, pose_flag) in [(target, "--target"), (posed, "--orientation")] {
        let args = cam.frame_args([901, 600]);
        assert!(args.contains(pose_flag), "{pose_flag}: {args}");
        // 单引号内是紧凑 JSON，PowerShell 可直接粘贴；默认曝光不追加。
        let suffix = format!(
            " --width 901 --height 600 --exposure '{}'",
            serde_json::to_string(&exposure)?
        );
        assert!(args.ends_with(&suffix), "{args}");
        let start = args.find("--exposure '").unwrap() + "--exposure '".len();
        let end = start + args[start..].find('\'').unwrap();
        let json = &args[start..end];
        assert!(!json.contains(' '), "曝光 JSON 必须是紧凑的: {json}");
        assert_eq!(serde_json::from_str::<Exposure>(json)?, exposure);
        // 机位参数仍可用空白拆分还原眼点；曝光只占用末尾一个引号参数。
        let words: Vec<_> = args.split_whitespace().collect();
        let point =
            |i: usize| Vec3::from_array(std::array::from_fn(|j| words[i + j].parse().unwrap()));
        assert_eq!(words[0], "--eye");
        assert!(cam.eye().distance(point(1)) < 1e-5);
    }
    let plain = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5).frame_args([901, 600]);
    assert!(!plain.contains("--exposure"));
    assert!(plain.ends_with("--width 901 --height 600"));
    Ok(())
}
#[test]
fn lens_changes_projection_not_pose() {
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
    for mm in [12., 24., 35., 50., 85., 200.] {
        let lens = cam.with_focal_mm(mm).unwrap();
        assert_eq!(cam.eye(), lens.eye());
        assert_eq!(cam.rotation(), lens.rotation());
        assert!((lens.focal_mm() - mm).abs() < 0.0001);
        // matrix 为投影视图积，先将相机局部的上方向转到世界空间。
        let up = lens.rotation() * Vec3::Y;
        assert!(((lens.matrix(1.5) * up.extend(0.)).y - mm / 12.).abs() < 0.0001);
        assert_eq!(
            lens.refit(-Vec3::ONE, Vec3::ONE, 1.5).vertical_fov(),
            lens.vertical_fov()
        );
    }
    assert!(cam.with_vertical_fov(f32::NAN).is_err());
    assert!(cam.with_focal_mm(0.).is_err());
    let limits = Orbit::focal_range();
    for fov in [Orbit::FOV_MIN, Orbit::FOV_MAX] {
        let mm = cam.with_vertical_fov(fov).unwrap().focal_mm();
        assert!(limits.contains(&mm));
        assert!((cam.with_focal_mm(mm).unwrap().vertical_fov() - fov).abs() < 2e-5);
    }
    assert!(cam.with_focal_mm(limits.start().next_down()).is_err());
    assert!(cam.with_focal_mm(limits.end().next_up()).is_err());
}
#[test]
fn frames_all_corners() {
    for aspect in [0.4, 1., 2.4] {
        let bounds = Vec3::new(3., 2., 5.);
        let camera = Orbit::fit(-bounds, bounds, aspect);
        for i in 0..8 {
            let sign = |bit| if i & bit == 0 { -1. } else { 1. };
            let p = camera
                .matrix(aspect)
                .project_point3(bounds * Vec3::new(sign(1), sign(2), sign(4)));
            assert!(p.x.abs() < 1. && p.y.abs() < 1. && (0.0..=1.0).contains(&p.z));
        }
    }
}

#[test]
fn pivot_is_not_a_clipping_plane() {
    // 不改变任何光线，仅移动导航中心；斜板贯穿原来的近端和远端。
    let orbit = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
    let at = |distance| {
        orbit
            .with_pose(Vec3::ZERO, Quat::IDENTITY, distance)
            .unwrap()
    };
    let matrix = at(4.).matrix(1.5);
    for dist in [0.02, 8., 15000.] {
        assert_eq!(at(dist).matrix(1.5), matrix);
    }
    let mut previous = 1.;
    for depth in [0.0001, 0.01, 3., 8., 1e6] {
        let p = matrix.project_point3(Vec3::new(0.2, 0.1, -1.) * depth);
        assert!(p.z > 0. && p.z < previous, "{p:?}");
        previous = p.z;
    }
    assert!(matrix.project_point3(Vec3::Z).z < 0.);
}

fn physical(aperture: f32, shutter_seconds: f32, iso: f32) -> Exposure {
    Exposure {
        mode: ExposureMode::Physical,
        aperture,
        shutter_seconds,
        iso,
        ..Exposure::default()
    }
}

#[test]
fn exposure_defaults_to_legacy_manual_ev0_and_roundtrips_json() -> anyhow::Result<()> {
    fn contract<
        T: Copy
            + std::fmt::Debug
            + PartialEq
            + serde::Serialize
            + serde::de::DeserializeOwned
            + schemars::JsonSchema
            + Default,
    >() {
    }
    contract::<Exposure>();
    let exposure = Exposure::default();
    assert_eq!(exposure.mode, ExposureMode::Manual);
    assert_eq!(exposure.ev100, 0.);
    assert_eq!(exposure.compensation, 0.);
    assert_eq!(exposure.validate()?, exposure);
    assert_eq!(exposure.manual_ev100(), 0.);
    // inspect/保存摘要使用同一 JSON 形状；模式是 snake_case，六个字段齐全。
    let json = serde_json::to_value(exposure)?;
    assert_eq!(json["mode"], "manual");
    for key in [
        "ev100",
        "aperture",
        "shutter_seconds",
        "iso",
        "compensation",
    ] {
        assert!(json[key].is_number(), "缺少 {key}");
    }
    assert_eq!(serde_json::from_value::<Exposure>(json)?, exposure);
    // 旧 JSON 没有新字段时落到默认；只写模式与补偿也能读。
    let partial: Exposure = serde_json::from_str(r#"{"mode":"auto","compensation":1.5}"#)?;
    assert_eq!(partial.mode, ExposureMode::Auto);
    assert_eq!(partial.compensation, 1.5);
    assert_eq!(partial.ev100, 0.);
    assert_eq!(partial.aperture, Exposure::default().aperture);
    assert_eq!(partial.shutter_seconds, Exposure::default().shutter_seconds);
    assert_eq!(partial.iso, 100.);
    for (mode, name) in [
        (ExposureMode::Manual, "manual"),
        (ExposureMode::Physical, "physical"),
        (ExposureMode::Auto, "auto"),
    ] {
        assert_eq!(serde_json::to_value(mode)?, name);
        assert_eq!(name.parse::<ExposureMode>()?, mode);
        assert_eq!(mode.as_str(), name);
    }
    assert!("bulb".parse::<ExposureMode>().is_err());
    assert_eq!(ExposureMode::default(), ExposureMode::Manual);
    Ok(())
}

#[test]
fn exposure_validation_checks_every_field_finite_and_in_range() {
    macro_rules! range {
        ($field:ident, $min:expr, $max:expr, $bad:expr) => {{
            let mut e = Exposure::default();
            e.$field = $min;
            assert!(e.validate().is_ok(), "{} 下界应合法", stringify!($field));
            e.$field = $max;
            assert!(e.validate().is_ok(), "{} 上界应合法", stringify!($field));
            for bad in $bad {
                e.$field = bad;
                assert!(
                    e.validate().is_err(),
                    "{} = {bad} 应被拒绝",
                    stringify!($field)
                );
            }
        }};
    }
    range!(
        ev100,
        Exposure::EV100_MIN,
        Exposure::EV100_MAX,
        [
            Exposure::EV100_MIN - 1.,
            Exposure::EV100_MAX + 1.,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ]
    );
    range!(
        aperture,
        Exposure::APERTURE_MIN,
        Exposure::APERTURE_MAX,
        [
            0.,
            -1.,
            Exposure::APERTURE_MIN / 2.,
            Exposure::APERTURE_MAX * 2.,
            f32::NAN,
            f32::INFINITY,
        ]
    );
    range!(
        shutter_seconds,
        Exposure::SHUTTER_SECONDS_MIN,
        Exposure::SHUTTER_SECONDS_MAX,
        [
            0.,
            -0.1,
            Exposure::SHUTTER_SECONDS_MIN / 10.,
            Exposure::SHUTTER_SECONDS_MAX * 2.,
            f32::NAN,
            f32::INFINITY,
        ]
    );
    range!(
        iso,
        Exposure::ISO_MIN,
        Exposure::ISO_MAX,
        [
            0.,
            -100.,
            Exposure::ISO_MIN / 2.,
            Exposure::ISO_MAX * 2.,
            f32::NAN,
            f32::INFINITY,
        ]
    );
    range!(
        compensation,
        Exposure::COMPENSATION_MIN,
        Exposure::COMPENSATION_MAX,
        [
            Exposure::COMPENSATION_MIN - 1.,
            Exposure::COMPENSATION_MAX + 1.,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ]
    );
    // 每个模式都校验全部字段，未用到的物理参数不能带着非法值落盘。
    for mode in [
        ExposureMode::Manual,
        ExposureMode::Physical,
        ExposureMode::Auto,
    ] {
        let e = Exposure {
            mode,
            aperture: 0.,
            ..Exposure::default()
        };
        assert!(e.validate().is_err());
        let e = Exposure {
            mode,
            ev100: f32::NAN,
            ..Exposure::default()
        };
        assert!(e.validate().is_err());
    }
    let ok = Exposure {
        mode: ExposureMode::Physical,
        ev100: 5.,
        aperture: 2.8,
        shutter_seconds: 1. / 60.,
        iso: 400.,
        compensation: -1.25,
    };
    assert_eq!(ok.validate().unwrap(), ok);
}

#[test]
fn manual_ev100_follows_the_photographic_formula() {
    let manual = Exposure {
        mode: ExposureMode::Manual,
        ev100: 7.25,
        ..Exposure::default()
    };
    assert_eq!(manual.manual_ev100(), 7.25);
    // f/8、1/125 秒、ISO 100：log2(8² / (1/125) × 100 / 100) = log2(8000)。
    let standard = physical(8., 1. / 125., 100.);
    assert!((standard.manual_ev100() - 8000f32.log2()).abs() < 1e-5);
    assert!((standard.manual_ev100() - 12.965_784).abs() < 1e-4);
    // 晴天十六法则：f/16、1/100 秒、ISO 100 ≈ EV 14.64。
    let sunny = physical(16., 1. / 100., 100.);
    assert!((sunny.manual_ev100() - 14.643_856).abs() < 1e-4);
    // ISO 翻倍、快门时间翻倍或光圈放大 √2 倍，EV100 各减 1 档。
    let base = physical(2.8, 1. / 60., 400.);
    let expected = (2.8f32.powi(2) / (1. / 60.) * 100. / 400.).log2();
    assert!((base.manual_ev100() - expected).abs() < 1e-5);
    assert!((physical(2.8, 1. / 60., 800.).manual_ev100() - (expected - 1.)).abs() < 1e-4);
    assert!((physical(2.8, 1. / 30., 400.).manual_ev100() - (expected - 1.)).abs() < 1e-4);
    let wider = physical(2.8 / 2f32.sqrt(), 1. / 60., 400.);
    assert!((wider.manual_ev100() - (expected - 1.)).abs() < 1e-4);
    // 自动模式没有固定 EV：manual_ev100 只回显 ev100 占位，补偿不改它；
    // 引擎侧按测光 + compensation 决定，正值更亮。
    let auto = Exposure {
        mode: ExposureMode::Auto,
        ev100: -3.5,
        compensation: 2.,
        ..Exposure::default()
    };
    assert_eq!(auto.manual_ev100(), -3.5);
    assert_eq!(Exposure::AUTO_MIN_EV100, -10.);
    assert_eq!(Exposure::AUTO_MAX_EV100, 20.);
    assert_eq!(
        Exposure::EV100_RANGE,
        Exposure::EV100_MIN..=Exposure::EV100_MAX
    );
}

#[test]
fn exposure_rides_on_orbit_frames_and_bookmarks() -> anyhow::Result<()> {
    use crate::transforms::Transforms;
    let base = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
    assert_eq!(base.exposure(), Exposure::default());
    let auto = Exposure {
        mode: ExposureMode::Auto,
        ev100: 1.,
        compensation: 1.5,
        ..Exposure::default()
    };
    let cam = base.with_exposure(auto)?;
    assert_eq!(cam.exposure(), auto);
    // Orbit 的相等包含曝光：只改曝光也必须被导航/历史比较识别为变化。
    assert!(cam != base);
    // 曝光只改曝光，不动位姿、焦距与近裁。
    assert_eq!(cam.eye(), base.eye());
    assert_eq!(cam.rotation(), base.rotation());
    assert_eq!(cam.vertical_fov(), base.vertical_fov());
    assert_eq!(cam.near_clip(), base.near_clip());
    assert_eq!(cam.distance(), base.distance());
    // 非法曝光不会写进机位。
    for bad in [
        Exposure {
            ev100: f32::NAN,
            ..Exposure::default()
        },
        Exposure {
            aperture: 0.,
            ..Exposure::default()
        },
        Exposure {
            mode: ExposureMode::Auto,
            compensation: 99.,
            ..Exposure::default()
        },
    ] {
        assert!(base.with_exposure(bad).is_err());
    }
    assert_eq!(base.exposure(), Exposure::default());
    // 重新取景保留曝光。
    assert_eq!(cam.refit(-Vec3::ONE, Vec3::ONE, 2.).exposure(), auto);
    // 捕获与恢复：曝光随取景往返，matches 也把曝光算进去。
    let frame = Frame::capture(cam, 1.5)?;
    assert_eq!(frame.exposure, auto);
    let restored = frame.restore(base)?;
    assert_eq!(restored.exposure(), auto);
    assert!(frame.matches(restored));
    assert!(!frame.matches(base));
    assert!(!frame.matches(cam.with_exposure(Exposure::default())?));
    let value = serde_json::to_value(&frame)?;
    assert_eq!(value["exposure"]["mode"], "auto");
    assert_eq!(value["exposure"]["compensation"], 1.5);
    // 书签实体记住曝光，取回时一并恢复。
    let mut w = bevy_ecs::world::World::new();
    let exposure = physical(2.8, 1. / 60., 400.);
    let shot = base.with_exposure(exposure)?;
    Transforms.attach_camera(&mut w, base);
    ViewEdit::new(&mut w).remember(shot, 1.5)?;
    let saved = Views::read(&w).shot(1)?;
    assert_eq!(saved.exposure, exposure);
    assert_eq!(saved.restore(base)?.exposure(), exposure);
    assert!(saved.matches(shot));
    Ok(())
}

fn usd_document() -> anyhow::Result<crate::scene::Document> {
    let header = serde_json::to_vec(&serde_json::json!({
        "nodes": [
            {"name":"root","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0,"children":[1]},
            {"name":"child","matrix":Mat4::from_translation(Vec3::X).to_cols_array(),"mesh":0}
        ],
        "materials": [{"name":"m","double":true,"color":[1,1,1,1]}],
        "images": 0,
        "meshes": 1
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
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    crate::native::decode(&bytes, &textures)
}

#[test]
fn exposure_roundtrips_per_shot_in_all_usd_formats_and_defaults_legacy() -> anyhow::Result<()> {
    use crate::{
        archive::{Contents, Export, Usd},
        import::ModelFormat,
        transforms::Transforms,
    };
    use anyhow::Context as _;
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let mut doc = usd_document()?;
    let contents = Contents {
        enabled: true,
        items: vec![(0, "墙面".into(), Default::default())],
    };
    let fit = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
    let manual = Exposure {
        mode: ExposureMode::Manual,
        ev100: 3.25,
        ..Exposure::default()
    };
    let physical = physical(2.8, 1. / 60., 400.);
    let auto = Exposure {
        mode: ExposureMode::Auto,
        ev100: -1.,
        compensation: 1.5,
        ..Exposure::default()
    };
    let active = fit.with_exposure(manual)?.with_pose(
        Vec3::new(4., 1.2, -2.),
        Quat::from_rotation_y(0.41),
        3.7,
    )?;
    Transforms.attach_camera(&mut doc.world, active);
    let expected = [manual, physical, auto, Exposure::default()];
    for (i, exposure) in expected.into_iter().enumerate() {
        let shot = fit
            .with_exposure(exposure)?
            .with_vertical_fov(20. + i as f32 * 15.)?;
        doc.views_mut()
            .remember(shot, [1.5, 16. / 9., 4. / 3., 1.][i])?;
    }
    let model = Export::capture(&mut doc.world, contents, true)?;
    doc.views_mut().remove(2)?; // 快照独立于之后的删除。
    for ext in ["usda", "usd", "usdc", "usdz"] {
        let path = dir.path().join(format!("曝光.{ext}"));
        model.save(&path)?;
        let opened = Usd.open(&path)?;
        assert_eq!(opened.views().shots().len(), 4, "{ext}");
        assert_eq!(
            opened.views().active().context("缺少开场机位")?.exposure,
            manual,
            "{ext} 开场"
        );
        assert_eq!(
            opened.views().initial(fit, None)?.exposure(),
            manual,
            "{ext}"
        );
        for (i, exposure) in expected.into_iter().enumerate() {
            let number = i + 1;
            let frame = opened.views().shot(number)?;
            assert_eq!(frame.exposure, exposure, "{ext} 机位 {number}");
            assert_eq!(
                frame.restore(fit)?.exposure(),
                exposure,
                "{ext} 机位 {number}"
            );
            assert_eq!(
                opened.views().initial(fit, Some(number))?.exposure(),
                exposure,
                "{ext} 机位 {number}"
            );
            assert_eq!(
                frame.exposure.manual_ev100(),
                exposure.manual_ev100(),
                "{ext} 机位 {number}"
            );
        }
        if ext != "usda" {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        assert!(text.contains(r#"custom token rayweft:exposureMode = "manual""#));
        assert!(text.contains(r#"custom token rayweft:exposureMode = "physical""#));
        assert!(text.contains(r#"custom token rayweft:exposureMode = "auto""#));
        // 旧档完全没有曝光属性：按手动 EV0 打开，不把缺字段当成损坏。
        let legacy = dir.path().join("旧档.usda");
        let old = text
            .lines()
            .filter(|line| {
                ![
                    "rayweft:exposureMode",
                    "rayweft:ev100",
                    "rayweft:aperture",
                    "rayweft:shutterSeconds",
                    "rayweft:iso",
                    "rayweft:compensation",
                ]
                .iter()
                .any(|name| line.contains(name))
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&legacy, old)?;
        let migrated = Usd.open(&legacy)?;
        assert_eq!(
            migrated
                .views()
                .active()
                .context("旧档缺少开场机位")?
                .exposure,
            Exposure::default()
        );
        for number in 1..=4 {
            assert_eq!(
                migrated.views().shot(number)?.exposure,
                Exposure::default(),
                "旧档机位 {number}"
            );
        }
        assert_eq!(
            migrated.views().initial(fit, Some(3))?.exposure(),
            Exposure::default()
        );
        // 部分属性缺失时逐项沿用默认，但类型与数值仍要校验。
        let partial = dir.path().join("部分曝光.usda");
        let trimmed = text
            .lines()
            .filter(|line| {
                !line.contains("rayweft:shutterSeconds") && !line.contains("rayweft:compensation")
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&partial, trimmed)?;
        let partial = Usd.open(&partial)?;
        let active = partial.views().active().context("缺少开场机位")?.exposure;
        assert_eq!(active.mode, ExposureMode::Manual);
        assert_eq!(active.ev100, 3.25);
        assert_eq!(active.shutter_seconds, Exposure::default().shutter_seconds);
        assert_eq!(active.compensation, Exposure::default().compensation);
        // 未知模式、越界 EV100、零光圈与零快门都拒绝打开，并指出机位路径。
        for (name, from, to) in [
            (
                "坏模式.usda",
                r#"rayweft:exposureMode = "manual""#,
                r#"rayweft:exposureMode = "bulb""#,
            ),
            ("坏EV.usda", "rayweft:ev100 = 3.25", "rayweft:ev100 = 1000"),
            (
                "坏光圈.usda",
                "rayweft:aperture = 8",
                "rayweft:aperture = 0",
            ),
            (
                "坏快门.usda",
                "rayweft:shutterSeconds = 0.008",
                "rayweft:shutterSeconds = 0",
            ),
        ] {
            let invalid = dir.path().join(name);
            assert!(text.contains(from), "{name} 找不到替换目标 {from}");
            std::fs::write(&invalid, text.replacen(from, to, 1))?;
            let error = Usd.open(&invalid).err().context("未拒绝非法曝光")?;
            assert!(
                format!("{error:#}").contains("/Model/Cameras/"),
                "{name}: {error:#}"
            );
        }
    }
    Ok(())
}
