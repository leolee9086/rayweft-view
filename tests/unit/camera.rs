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
