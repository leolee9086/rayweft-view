use super::*;
#[test]
fn two_shifts_share_one_hold_and_focus_loss_resets_both() {
    let mut d = Detector::default();
    let a = Button::Key(KeyCode::ShiftLeft);
    let b = Button::Key(KeyCode::ShiftRight);
    let first = d.stroke(b, true, 1.).unwrap();
    assert!(first.down);
    assert_eq!(first.chord, key(KeyCode::ShiftLeft));
    assert!(d.stroke(a, true, 1.).is_none());
    assert!(d.stroke(b, false, 1.).is_none());
    assert_eq!(d.mods, SHIFT);
    let last = d.stroke(a, false, 1.).unwrap();
    assert_eq!(first.chord, last.chord);
    assert!(!last.down);
    assert_eq!(d.mods, 0);
    d.stroke(a, true, 1.);
    d.stroke(b, true, 1.);
    d.event(&WindowEvent::Focused(false));
    assert_eq!(d.mods, 0);
    assert!(d.stroke(b, false, 1.).is_none());
    assert!(d.stroke(a, true, 1.).unwrap().down);
}
