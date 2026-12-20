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
    let args = format!("rolled {}", cam.frame_args([640, 480]));
    let pose = parse_job(args.split_whitespace().map(str::to_owned))?;
    assert_eq!(pose.orientation, Some(cam.rotation().to_array()));
    assert_eq!(pose.orbit_distance, Some(2.));
    assert!(pose.target.is_none());
    let r = parse_job(
        "office --eye -1 0 1 --target 0 2 3 --vertical-fov 40 --sample-stats --no-fast-bounce"
            .split_whitespace()
            .map(str::to_owned),
    )?;
    assert_eq!(r.eye, Some([-1., 0., 1.]));
    assert_eq!(r.vertical_fov, Some(40.));
    assert!(r.sample_stats);
    assert_eq!(r.fast_bounce, Some(false));
    assert!(parse_job(["test".into(), "--eye".into()].into_iter()).is_err());
    Ok(())
}

#[test]
fn visual_and_raw_are_distinct_contracts() -> Result<()> {
    let job = |s: &str| parse_job(s.split_whitespace().map(str::to_owned));
    assert!(job("normal")?.validate_product(false).is_ok());
    assert!(job("enhanced")?.validate_product(true).is_err());
    assert!(job("enhanced --display-only")?.validate_product(true).is_ok());
    assert!(job("raw --sample-stats --display-only")?.validate_product(false).is_err());
    assert!(job("large --tile 511")?.validate_product(false).is_ok());
    assert!(job("large --tile 511 --display-only")?.validate_product(true).is_err());
    assert!(job("large --tile 511 --halo 16")?.validate_product(false).is_err());
    assert!(job("raw --tile 511 --sample-stats")?.validate_product(false).is_ok());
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
