use super::*;
#[test]
fn walking_is_level_and_flying_follows_view() -> Result<()> {
    let eye = Vec3::new(0., 2., 3.);
    let camera = Orbit::fit(Vec3::ZERO, Vec3::ONE, 1.).look_at(eye, Vec3::ZERO)?;
    let mut walk = camera;
    let mut fly = camera;
    let mut nav = Navigation {
        mode: Mode::Walk,
        speed: 2.,
    };
    nav.advance(&mut walk, Vec3::ONE, true, 0.5)?;
    assert!((walk.eye().y - eye.y).abs() < 1e-5);
    assert!((walk.eye().distance(eye) - 4.).abs() < 1e-5);
    nav.mode = Mode::Fly;
    nav.advance(&mut fly, Vec3::Z, false, 0.5)?;
    assert!(fly.eye().y < eye.y);
    assert!((fly.eye().distance(eye) - 1.).abs() < 1e-5);
    let before = fly.eye();
    look(&mut fly, 12., -24.)?;
    assert!(fly.eye().abs_diff_eq(before, 1e-5));
    nav.adjust(2.);
    assert!((nav.speed - 4.).abs() < 1e-6);
    nav.adjust(-2.);
    assert!((nav.speed - 2.).abs() < 1e-6);
    Ok(())
}
