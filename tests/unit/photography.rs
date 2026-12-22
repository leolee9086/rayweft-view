use super::{Settings, ShotClock};

#[test]
fn default_budget_does_not_specify_image_processing() {
    let Settings {
        timed,
        seconds,
        frames,
        exr,
        resolution,
    } = Settings::default();
    assert_eq!(
        (timed, seconds, frames, exr, resolution),
        (false, 60, 256, false, None)
    );
}

#[test]
fn shot_clock_excludes_pause() {
    let mut c = ShotClock::default();
    let t = std::time::Instant::now();
    let at = |ms| t + std::time::Duration::from_millis(ms);
    c.update(t, false);
    c.update(at(200), true);
    c.update(at(3000), true);
    c.update(at(4000), false);
    c.update(at(4800), false);
    assert_eq!(c.ms, 1000);
}

#[test]
fn later_success_must_not_mask_a_failed_photo() {
    let mut ui = super::Controls::default();
    ui.written("第一张写盘失败".into(), true);
    ui.written("第二张已保存".into(), false);
    assert_eq!(ui.write_failure.as_deref(), Some("第一张写盘失败"));
    assert_eq!(ui.write_status, "第二张已保存");
}
