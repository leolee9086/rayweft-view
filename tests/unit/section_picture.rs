use super::*;

#[test]
fn section_picture_button_routes_only_the_requested_drop() {
    let ctx = egui::Context::default();
    let mut overlay = Overlay::default();
    let run = |overlay: &mut Overlay, events| {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(680., 180.))),
            events,
            ..Default::default()
        };
        ctx.run_ui(raw, |root| {
            egui::Area::new("toolbar-picture".into())
                .fixed_pos(egui::pos2(12., 12.))
                .show(root.ctx(), |ui| {
                    ui.horizontal_wrapped(|ui| overlay.toolbar(ui));
                });
        })
    };
    let _ = run(&mut overlay, vec![]);
    let out = run(&mut overlay, vec![]);
    let pos = button(&out, "截面图片");
    let click = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    };
    for armed in [true, false, true] {
        let _ = run(&mut overlay, vec![Event::PointerMoved(pos), click(true)]);
        let _ = run(&mut overlay, vec![click(false)]);
        assert_eq!(overlay.picture.armed, armed);
    }
    let width = overlay.picture.width();
    assert_eq!(width, Some(1.));
    for file in ["a.PNG", "b.jpg", "C.JpEg", "d.webp"] {
        let path = Path::new(file);
        let mut batch = Batch::default();
        assert_eq!(batch.route(path, None), None);
        assert_eq!(batch.hover(path, width), Some(Source::Image(1.)));
        // 切换面板、关掉模式或修改宽度也不能改变已经开始的这次手势。
        assert_eq!(batch.route(path, None), Some(Source::Image(1.)));
        assert_eq!(batch.route(path, Some(2.)), Some(Source::Image(1.)));
        assert!(batch.drop_one());
        assert_eq!(batch.route(path, None), None);
    }
    for file in ["天球.hdr", "背景.EXR", "场景.usdz", "灯.ies"] {
        assert_eq!(Source::route(Path::new(file), width), None);
    }
    assert_eq!(
        Source::route(Path::new("图案.PAT"), width),
        Some(Source::Pat)
    );
}

#[test]
fn section_picture_waits_for_valid_release_then_shares_history_with_pat() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut doc, view) = scene(dir.path())?;
    let path = dir.path().join("非方形.png");
    let end = Sample { view, pixel: RIM };
    let mut drag = Drag::new(1, path.clone(), Source::Image(0.75), &mut doc)?;
    let hover = drag.start(end).unwrap()();
    assert!(matches!(drag.receive(hover, Ok(end))?, Update::Show));
    assert_eq!(drag.preview.as_ref().unwrap().mask[(400, 300)].a(), 0);
    let paint = |doc: &mut Document, pixel| -> Result<()> {
        let mut d = Drag::new(1, path.clone(), Source::Image(1.), doc)?;
        let sample = Sample { view, pixel };
        d.release(sample);
        let reply = d.start(sample).unwrap()();
        d.receive(reply, Ok(sample))?;
        d.apply(doc, view, 0)?;
        Ok(())
    };
    fs::write(&path, b"bad")?;
    assert!(paint(&mut doc, RIM).is_err());
    image::RgbaImage::from_pixel(5, 3, image::Rgba([11, 51, 80, 128])).save(&path)?;
    assert!(paint(&mut doc, HOLE).is_err());
    assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], 0);
    drag.release(end);
    let reply = drag.start(end).unwrap()();
    assert!(matches!(drag.receive(reply, Ok(end))?, Update::Apply(0)));
    fs::rename(&path, dir.path().join("已经移走"))?;
    assert!(drag.apply(&mut doc, view, 0)?.contains("5×3"));
    let mut before = vec![];
    let stat = doc.section(None, FACE)?.write_svg(&mut before)?;
    assert_eq!(stat.fills[0].image_px, Some([5, 3]));
    assert_eq!(stat.fills[0].unit_m, 0.75);
    let pat = dir.path().join("替换.pat");
    fs::write(&pat, ONE)?;
    let (drag, _) = release(&mut doc, view, &pat)?;
    drag.apply(&mut doc, view, 0)?;
    let mut after = vec![];
    assert_eq!(
        doc.section(None, FACE)?.write_svg(&mut after)?.fills[0].image_px,
        None
    );
    for (redo, expected) in [(false, before), (true, after)] {
        Transforms.replay_with(&mut doc.world, redo, |_, _| Ok(()))?;
        let mut svg = vec![];
        doc.section(None, FACE)?.write_svg(&mut svg)?;
        assert_eq!(svg, expected);
    }
    Ok(())
}
