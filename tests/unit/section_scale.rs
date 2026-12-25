use super::*;
use rayweft_view::clipping::section::{PatEdit, PatReview};

fn click(overlay: &mut Overlay, view: View, labels: &[&str]) -> ScaleAction {
    let ctx = egui::Context::default();
    for &label in labels {
        for _ in 0..2 {
            let _ = frame(&ctx, overlay, view, vec![]);
        }
        let out = frame(&ctx, overlay, view, vec![]);
        let pos = button(&out, label);
        let event = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        let _ = frame(
            &ctx,
            overlay,
            view,
            vec![Event::PointerMoved(pos), event(true)],
        );
        let _ = frame(&ctx, overlay, view, vec![event(false)]);
    }
    overlay.scale.as_mut().unwrap().action.take().unwrap()
}

fn decide(edit: &Arc<PatEdit>, view: View, label: &str) -> Result<ScaleAction> {
    let PatReview::Ask {
        suggested,
        original,
    } = edit.review()?
    else {
        panic!("过密未询问");
    };
    let mut panel = Overlay {
        scale: Some(ScaleDialog::dense(suggested, original)),
        ..Default::default()
    };
    assert!(panel.modal());
    let action = click(&mut panel, view, &[label]);
    assert!(panel.hint(String::new()) && !panel.modal());
    Ok(action)
}

fn unit(doc: &mut Document) -> Result<f64> {
    let report = doc.section(None, FACE)?.write_svg(&mut Vec::new())?;
    assert_eq!(report.holes, 1);
    assert_eq!(report.fills.len(), 1);
    assert!(report.fills[0].strokes > 0);
    Ok(report.fills[0].unit_m)
}

#[test]
fn ask_first_then_apply_reopen_and_adjust_without_the_source() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut doc, view) = scene(tmp.path())?;
    let path = tmp.path().join("单项.pat");
    fs::write(
        &path,
        "*细线
0,0,0,0,1",
    )?;
    let (mut drag, next) = release(&mut doc, view, &path)?;
    fs::rename(&path, tmp.path().join("已经改名"))?;
    let edit = drag.prepare_pat(&mut doc, view, Some(ready(next)))?;
    assert!(matches!(decide(&edit, view, "取消")?, ScaleAction::Cancel));
    let ScaleAction::Apply(original) = decide(&edit, view, "否，保留原比例")? else {
        panic!()
    };
    assert_eq!(original.pattern().unit_m(), 0.001);
    let ScaleAction::Apply(adjusted) = decide(&edit, view, "是，自动缩放")? else {
        panic!()
    };
    assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], 0);
    let u = adjusted.pattern().unit_m();
    assert!(u > 0.001);
    assert!(adjusted.apply(&mut doc)?);
    assert!(original.apply(&mut doc).is_err(), "旧答复不能覆盖新绑定");
    assert_eq!(unit(&mut doc)?, u);
    let saved = tmp.path().join("重开.usdz");
    doc.export_snapshot(None)?.save(&saved)?;
    let mut doc = Usd.open(&saved)?;
    assert_eq!(unit(&mut doc)?, u);
    let mut drag = Drag::from_input(2, None, &mut doc)?;
    let sample = Sample { view, pixel: RIM };
    drag.release(sample);
    let reply = drag.start(sample).unwrap()();
    assert!(matches!(drag.receive(reply, Ok(sample))?, Update::Adjust));
    let edit = drag.prepare_pat(&mut doc, view, None)?;
    let mut panel = Overlay {
        scale: Some(ScaleDialog::adjust(edit)),
        ..Default::default()
    };
    let ScaleAction::Check(edit, value) = click(&mut panel, view, &["加倍", "应用比例"])
    else {
        panic!()
    };
    assert_eq!(value, 2. * u);
    assert!(edit.check(value)?.apply(&mut doc)?);
    assert_eq!(unit(&mut doc)?, value);
    for (redo, want) in [(false, u), (true, value)] {
        Transforms.replay_with(&mut doc.world, redo, |_, _| Ok(()))?;
        assert_eq!(unit(&mut doc)?, want);
    }
    Ok(())
}

#[test]
fn no_safe_pitch_offers_manual_edit_instead_of_silent_acceptance() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut doc, view) = scene(tmp.path())?;
    let path = tmp.path().join("错位.pat");
    // 原点距中心一米时原比例能落笔，三米时不能。两者按可分辨的周期放大后都落空。
    for y in [1, 3] {
        fs::write(
            &path,
            format!(";%UNITS=M\n*错位\n0,0,{y},0,10,0.0005,-0.0005"),
        )?;
        let (mut drag, next) = release(&mut doc, view, &path)?;
        let edit = drag.prepare_pat(&mut doc, view, Some(ready(next)))?;
        assert_eq!(edit.check(1.).is_ok(), y == 1);
        let PatReview::Manual(edit) = edit.review()? else {
            panic!("不能跳过确认或推荐空白比例")
        };
        let mut panel = Overlay {
            scale: Some(ScaleDialog::adjustment(edit, true)),
            ..Default::default()
        };
        assert!(matches!(
            click(&mut panel, view, &["取消"]),
            ScaleAction::Cancel
        ));
        assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], 0);
    }
    Ok(())
}

#[test]
fn library_budget_overflow_is_optional_and_replacement_is_one_undo() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut doc, view) = scene(tmp.path())?;
    let path = tmp.path().join("多项.pat");
    fs::write(
        &path,
        format!(
            "{ONE}
*点划
0,0,0,0,0.1,0.00000001,-0.00000002"
        ),
    )?;
    let pick = |doc: &mut Document, i| {
        let (mut drag, step) = release(doc, view, &path)?;
        assert!(matches!(step, Update::Choose));
        let pat = drag.choose(i)?()?;
        drag.prepare_pat(doc, view, Some(pat))
    };
    let PatReview::Ready(first) = pick(&mut doc, 0)?.review()? else {
        panic!("普通密度不应打断")
    };
    assert!(first.apply(&mut doc)?);
    let edit = pick(&mut doc, 1)?;
    assert!(matches!(
        decide(&edit, view, "否，不放置")?,
        ScaleAction::Cancel
    ));
    assert_eq!(unit(&mut doc)?, 1.);
    let ScaleAction::Apply(done) = decide(&edit, view, "是，自动缩放")? else {
        panic!()
    };
    assert!(done.apply(&mut doc)?);
    assert!(unit(&mut doc)? > 1.);
    Transforms.replay_with(&mut doc.world, false, |_, _| Ok(()))?;
    assert_eq!(unit(&mut doc)?, 1.);
    Ok(())
}
