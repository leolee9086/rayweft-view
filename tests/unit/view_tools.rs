use super::*;
#[test]
fn standard_views() {
    let mut cam = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.);
    let d = cam.distance();
    for (_, view) in Direction::ALL {
        ViewTools.orient(&mut cam, view);
        assert!(cam.matrix(1.).is_finite());
        assert!((cam.eye().length() - d).abs() < 1e-4);
    }
    ViewTools.orient(&mut cam, Direction::Top);
    assert!(cam.eye().normalize().dot(glam::Vec3::Y) > 0.999);
}
