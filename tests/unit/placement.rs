use super::*;

fn anchor(normal: Vec3) -> Anchor {
    Anchor {
        document: 1,
        point: Vec3::ZERO,
        normal,
        source: "surface",
        marker: 1.,
    }
}

#[test]
fn support_plane_and_pointer_round_trip() -> Result<()> {
    let size = Vec3::new(4., 6., 8.);
    assert_eq!(anchor(Vec3::Y).centre(size), Vec3::Y * 3.);
    assert_eq!(anchor(-Vec3::Z).centre(size), -Vec3::Z * 4.);
    let normal = Vec3::new(-1., 1., 0.).normalize();
    let contact = anchor(normal).centre(size) + Vec3::new(2., -3., 4.);
    assert!(contact.dot(normal).abs() < 1e-5);
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).look_at(Vec3::new(0., 2., 6.), Vec3::ZERO)?;
    for (pixel, expected) in [([750., 490.], "ground"), ([300., 12.], "focus")] {
        let dir = Picking::direction(cam, [1000, 650], pixel)?;
        let (p, _, source) = fallback(cam, dir);
        assert_eq!(source, expected);
        if expected == "ground" {
            assert!(p.y.abs() < 1e-5);
        }
        let projected = project(cam, [1000, 650], p).unwrap();
        assert!(projected.distance(egui::pos2(pixel[0], pixel[1])) < 0.001);
    }
    Ok(())
}

#[test]
fn placement_skips_ground_before_clip_and_preserves_off_axis_cursor() -> Result<()> {
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::new(0., 1., 0.), Vec3::new(0., 1., -2.))?;
    let size = [1000, 650];
    let pixel = [730., 632.];
    let dir = Picking::direction(cam, size, pixel)?;
    let (ground, _, source) = fallback(cam, dir);
    assert_eq!(source, "ground");
    let clipped = cam.with_near_clip(3.)?;
    assert!(project(clipped, size, ground).is_none());
    assert!(project(clipped, size, cam.eye() - 3. * Vec3::Z).is_some());
    let (focus, _, source) = fallback(clipped, dir);
    assert_eq!(source, "focus");
    assert!(-focus.z > 3.);
    let pos = project(clipped, size, focus).unwrap();
    assert!(pos.distance(egui::pos2(pixel[0], pixel[1])) < 0.001);
    Ok(())
}

#[test]
fn exact_bounds_wait_for_release_even_when_hidden() {
    use std::time::Duration;
    let mut p = Preview::new(7, anchor(Vec3::Y));
    p.dimensions(Vec3::ONE, false);
    p.presented = true;
    p.dragging = true;
    p.dimensions(Vec3::splat(2.), true);
    assert!(!p.presented && p.exact);
    assert!(!p.can_commit(Duration::from_secs(5)));
    p.presented = true;
    assert!(!p.can_commit(Duration::ZERO));
    p.dragging = false;
    assert!(p.can_commit(Duration::ZERO));
    p.presented = false;
    assert!(!p.can_commit(Duration::ZERO));
    assert!(p.can_commit(Duration::from_millis(200)));
}
