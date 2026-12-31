use super::*;
#[test]
fn time_budget_is_independent() {
    let limit = |s: &str| {
        parse_job(s.split_whitespace().map(str::to_owned))
            .unwrap()
            .frame_limit()
    };
    assert_eq!(limit("job").unwrap(), 64);
    assert_eq!(limit("job --budget-ms 5000").unwrap(), 1 << 24);
    assert_eq!(limit("job --budget-ms 5000 --frames 9").unwrap(), 9);
    assert!(limit("job --budget-ms 0").is_err());
    let ms = std::time::Duration::from_millis;
    assert_eq!(batch_size(128, ms(300), ms(5000)), 64);
    assert_eq!(batch_size(128, ms(4999), ms(5000)), 1);
}
#[test]
fn stage_times_do_not_overlap() {
    let start = Instant::now();
    let mut clock = StageClock::new(start);
    for key in [
        "import",
        "pilot",
        "render",
        "readback",
        "render",
        "exr_write",
    ] {
        clock.mark(key);
    }
    let mut r = json!({});
    clock.finish(&mut r, start);
    let sum = r["stage_ms"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_f64().unwrap())
        .sum::<f64>();
    assert!((r["through_write_ms"].as_f64().unwrap() - sum).abs() < 1e-6);
    let wait = RenderWait(std::time::Duration::from_millis(3));
    assert_eq!(
        wait.breakdown(10.),
        json!({"host_submit_and_control":7.,"explicit_wait":3.})
    );
}
#[test]
fn copied_camera() -> Result<()> {
    let cam = rayweft_view::camera::Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.).with_pose(
        glam::Vec3::Y,
        glam::Quat::from_rotation_z(0.6),
        2.,
    )?;
    let cam = cam.with_near_clip(1.987654)?;
    let args = format!("rolled {}", cam.frame_args([640, 480]));
    crate::export::PreviewOptions::parse(args.split_whitespace().skip(1).map(Into::into))?;
    let pose = parse_job(args.split_whitespace().map(str::to_owned))?;
    assert_eq!(pose.view.near_clip, Some(cam.near_clip()));
    assert_eq!(pose.view.orientation, Some(cam.rotation().to_array()));
    assert_eq!(pose.view.orbit_distance, Some(2.));
    assert!(pose.view.target.is_none());
    let r = parse_job(
        "office --eye -1 0 1 --target 0 2 3 --vertical-fov 40 --sample-stats --no-fast-bounce"
            .split_whitespace()
            .map(str::to_owned),
    )?;
    assert_eq!(r.view.eye, Some([-1., 0., 1.]));
    assert_eq!(r.view.vertical_fov, Some(40.));
    assert!(r.sample_stats);
    assert_eq!(r.fast_bounce, Some(false));
    assert!(parse_job(["test".into(), "--eye".into()].into_iter()).is_err());
    Ok(())
}

#[test]
fn document_camera_and_overrides() -> Result<()> {
    let (min, max) = (-glam::Vec3::ONE, glam::Vec3::ONE);
    let fit = Orbit::fit(min, max, 16. / 9.);
    use rayweft_view::camera::{ViewEdit, Views};
    let mut world = bevy_ecs::world::World::new();
    let views = Views::read(&world);
    let job = |s: &str| parse_job(s.split_whitespace().map(str::to_owned));
    let legacy = job("old --vertical-fov 30")?.camera(&views, min, max)?;
    assert!(legacy == fit.with_vertical_fov(30.)?.refit(min, max, 16. / 9.));
    assert!(job("clip --near-clip 0.1")?.camera(&views, min, max)? == fit.with_near_clip(0.1)?);
    let shot = fit
        .with_pose(glam::Vec3::Y, glam::Quat::from_rotation_z(0.7), 2.)?
        .with_near_clip(1.85)?;
    ViewEdit::new(&mut world).remember(shot, 1.5)?;
    ViewEdit::new(&mut world).set_active(legacy, 1.5)?;
    let views = Views::read(&world);
    let resolve = |s: &str| job(s)?.camera(&views, min, max);
    assert!(views.active().unwrap().matches(resolve("open")?));
    assert!(views.shot(1)?.matches(resolve("by-number --shot 1")?));
    let zoom = resolve("zoom --shot 1 --vertical-fov 33")?;
    assert_eq!(zoom.eye(), shot.eye());
    assert_eq!(zoom.vertical_fov(), 33.);
    assert_eq!(zoom.near_clip(), 1.85);
    let changed = resolve("shot --shot 1 --near-clip 2 --focal-mm 35")?;
    assert_eq!(changed.near_clip(), 2.);
    assert_eq!(changed.eye(), shot.eye());
    assert!((changed.focal_mm() - 35.).abs() < 1e-4);
    assert!(resolve("conflict --focal-mm 35 --vertical-fov 45").is_err());
    assert!(resolve("invalid --near-clip 0").is_err());
    assert!(resolve("invalid --near-clip 1000000").is_err());
    assert_eq!(views.shot(1)?.near_clip(), 1.85);
    let explicit = resolve("explicit --eye 0 0 2 --target 0 0 0")?;
    assert_eq!(explicit.vertical_fov(), 30.);
    assert_eq!(explicit.eye(), 2. * glam::Vec3::Z);
    assert!(resolve("invalid --shot 0").is_err());
    assert!(resolve("missing --shot 2").is_err());
    assert!(resolve("partial --shot 1 --eye 0 0 1").is_err());
    Ok(())
}

#[test]
fn camera_fields_are_strict_and_flat_in_mcp() -> Result<()> {
    let schema = serde_json::to_value(schemars::schema_for!(Request))?;
    let mut j = json!({"name":"shot", "width":320, "height":200, "near_clip":0.015});
    for key in [
        "near_clip",
        "vertical_fov",
        "focal_mm",
        "orientation",
        "shot",
    ] {
        assert!(schema["properties"].get(key).is_some(), "MCP 缺少 {key}");
    }
    let r = serde_json::from_value::<Request>(j.clone())?;
    assert_eq!(r.view.near_clip, Some(0.015));
    j["near_clpi"] = json!(1.);
    assert!(serde_json::from_value::<Request>(j).is_err());
    for flag in ["near-clip", "vertical-fov", "focal-mm", "orbit-distance"] {
        for bad in ["NaN", "inf", "-inf", "1e120"] {
            let args = format!("--{flag} {bad}");
            assert!(
                parse_job(
                    "bad"
                        .split_whitespace()
                        .chain(args.split_whitespace())
                        .map(str::to_owned)
                )
                .is_err()
            );
            assert!(
                crate::export::PreviewOptions::parse(args.split_whitespace().map(Into::into))
                    .is_err()
            );
        }
    }
    Ok(())
}

#[test]
fn cache_audit_requires_explicit_tiled_pilot() -> Result<()> {
    let job = |s: &str| parse_job(s.split_whitespace().map(str::to_owned));
    let flags = "raw --sample-stats --tile 128 --cache-pilot 1";
    assert!(!job(flags)?.cache_audit);
    let valid = job(&format!("{flags} --cache-audit"))?;
    assert!(valid.cache_audit);
    valid.validate_product(false)?;
    let schema = serde_json::to_value(schemars::schema_for!(Request))?;
    assert_eq!(schema["properties"]["cache_audit"]["type"], "boolean");
    assert!(!valid.cache_queue);
    assert_eq!(schema["properties"]["cache_queue"]["type"], "boolean");
    let queue = job(&format!("{flags} --cache-audit --cache-queue"))?;
    assert!(queue.cache_queue);
    queue.validate_product(false)?;
    let alone = job(&format!("{flags} --cache-queue"))?;
    assert!(
        alone
            .validate_product(false)
            .unwrap_err()
            .to_string()
            .contains("--cache-queue")
    );
    for invalid in [
        "--tile 128 --cache-pilot 1",
        "--sample-stats --cache-pilot 1",
        "--sample-stats --tile 128",
    ] {
        let r = job(&format!("bad --cache-audit {invalid}"))?;
        assert!(
            r.validate_product(false)
                .unwrap_err()
                .to_string()
                .contains("--cache-audit")
        );
    }
    Ok(())
}

#[test]
fn panorama_checks_one_face_not_the_stitched_frame() -> Result<()> {
    let layout = |args: &str| {
        let request = parse_job(args.split_whitespace().map(str::to_owned))?;
        request.validate_product(false)?;
        request.render_layout(request.frame_limit()?)
    };
    for (w, side) in [(64, 64), (4096, 1024), (8192, 2048)] {
        let (size, paging) = layout(&format!("p --width {w} --height {} --panorama", w / 2))?;
        assert_eq!(size, [side; 2]);
        assert!(paging.is_none());
    }
    for bad in [
        "p --width 8194 --height 4097 --panorama",
        "p --width 4096 --height 2049 --panorama",
        "p --width 4096 --height 2048 --panorama --tile 512",
        "p --width 4096 --height 2048 --panorama --sample-stats",
    ] {
        assert!(layout(bad).is_err(), "{bad}");
    }
    let (size, paging) = layout("flat --width 4096 --height 2048")?;
    assert_eq!(size, [4096, 2048]);
    assert!(paging.is_some());
    Ok(())
}

#[test]
fn visual_and_raw_are_distinct_contracts() -> Result<()> {
    let job = |s: &str| parse_job(s.split_whitespace().map(str::to_owned));
    assert!(job("normal")?.validate_product(false).is_ok());
    assert!(job("enhanced")?.validate_product(true).is_err());
    assert!(
        job("enhanced --display-only")?
            .validate_product(true)
            .is_ok()
    );
    assert!(
        job("raw --sample-stats --display-only")?
            .validate_product(false)
            .is_err()
    );
    assert!(job("large --tile 511")?.validate_product(false).is_ok());
    assert!(
        job("large --tile 511 --display-only")?
            .validate_product(true)
            .is_ok()
    );
    assert!(job("large --tile 511")?.validate_product(true).is_err());
    assert!(
        job("large --tile 511 --halo 16")?
            .validate_product(false)
            .is_err()
    );
    assert!(
        job("raw --tile 511 --sample-stats")?
            .validate_product(false)
            .is_ok()
    );
    Ok(())
}

#[test]
fn enhanced_comparison_requires_two_fixed_paged_display_passes() -> Result<()> {
    let job = |s: &str| parse_job(s.split_whitespace().map(str::to_owned));
    for ok in [
        "order --tile 511 --frames 3 --verify-order --display-only",
        "size --width 4097 --frames 2 --compare-tile 768 --display-only",
    ] {
        let request = job(ok)?;
        request.validate_product(true)?;
        // 不能在增强插件未启用时悄悄改成原生对照。
        assert!(request.validate_product(false).is_err());
    }
    for bad in [
        "--tile 511 --verify-order",
        "--verify-order --display-only",
        "--tile 511 --budget-ms 200 --display-only --verify-order",
        "--tile 511 --display-only --verify-order --compare-tile 512",
        "--tile 511 --display-only --verify-order --signals",
        "--tile 511 --display-only --sample-stats --verify-order",
    ] {
        assert!(
            job(&format!("bad {bad}"))?.validate_product(true).is_err(),
            "{bad}"
        );
    }
    Ok(())
}

#[test]
fn native_comparison_requires_a_fixed_paged_linear_product() -> Result<()> {
    let job = |s: &str| parse_job(s.split_whitespace().map(str::to_owned));
    for ok in [
        "native --tile 64 --verify-order",
        "native --tile 1025 --compare-tile 2048 --reverse-tiles",
        "native --width 4097 --verify-order",
        "native --width 3840 --height 2160 --compare-tile 64",
    ] {
        let req = job(ok)?;
        assert!(req.comparing());
        req.validate_product(false)?;
        assert!(req.validate_product(true).is_err());
    }
    for bad in [
        "--verify-order",
        "--compare-tile 512",
        "--tile 511 --verify-order --compare-tile 512",
        "--tile 511 --verify-order --display-only",
        "--tile 511 --verify-order --cache-pilot 1",
        "--tile 511 --verify-order --halo 1",
        "--tile 511 --verify-order --signals",
        "--tile 511 --compare-tile 511",
        "--tile 511 --compare-tile 63",
        "--tile 511 --compare-tile 2049",
        "--tile 511 --compare-tile 512 --budget-ms 100",
        "--sample-stats --tile 511 --verify-order",
        "--sample-stats --tile 511 --cache-pilot 1 --compare-tile 1025",
    ] {
        assert!(
            job(&format!("bad {bad}"))?.validate_product(false).is_err(),
            "{bad}"
        );
    }
    job("raw --tile 511 --sample-stats --cache-pilot 1 --compare-tile 1024")?
        .validate_product(false)?;
    Ok(())
}

#[test]
fn cancelled_or_existing_destination_never_publishes() -> Result<()> {
    use std::sync::atomic::AtomicBool;
    let root = tempfile::tempdir()?;
    let dest = root.path().join("result");
    let stage = tempfile::tempdir_in(root.path())?;
    std::fs::write(stage.path().join("example"), b"test")?;
    assert!(publish_directory(&stage, &dest, &AtomicBool::new(true)).is_err());
    assert!(!dest.exists());
    publish_directory(&stage, &dest, &AtomicBool::new(false))?;
    let other = tempfile::tempdir_in(root.path())?;
    assert!(publish_directory(&other, &dest, &AtomicBool::new(false)).is_err());
    assert_eq!(std::fs::read(dest.join("example"))?, b"test");
    Ok(())
}
