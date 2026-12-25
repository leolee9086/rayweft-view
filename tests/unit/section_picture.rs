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
        crate::ui_frame::run(&ctx, raw, |root| {
            egui::Area::new("toolbar-picture".into())
                .fixed_pos(egui::pos2(12., 12.))
                .show(root.ctx(), |ui| {
                    ui.horizontal_wrapped(|ui| overlay.toolbar(ui, Some(0)));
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
    let mut choose = |text: &str| {
        let out = run(&mut overlay, vec![]);
        let pos = button(&out, text);
        let click = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        let _ = run(&mut overlay, vec![Event::PointerMoved(pos), click(true)]);
        let _ = run(&mut overlay, vec![click(false)]);
        (overlay.brush, overlay.picture.armed)
    };
    assert_eq!(choose("截面材质"), (Some(Brush::Region), false));
    assert_eq!(choose("整面"), (Some(Brush::Face), false));
    assert_eq!(choose("截面图片"), (None, true));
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
        let pattern = ready(d.receive(reply, Ok(sample))?);
        d.apply(doc, view, pattern)?;
        Ok(())
    };
    fs::write(&path, b"bad")?;
    assert!(paint(&mut doc, RIM).is_err());
    image::RgbaImage::from_pixel(5, 3, image::Rgba([11, 51, 80, 128])).save(&path)?;
    assert!(paint(&mut doc, HOLE).is_err());
    assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], 0);
    drag.release(end);
    let reply = drag.start(end).unwrap()();
    let pattern = ready(drag.receive(reply, Ok(end))?);
    fs::rename(&path, dir.path().join("已经移走"))?;
    assert!(drag.apply(&mut doc, view, pattern)?.contains("5×3"));
    let mut before = vec![];
    let stat = doc.section(None, FACE)?.write_svg(&mut before)?;
    assert_eq!(stat.fills[0].image_px, Some([5, 3]));
    assert_eq!(stat.fills[0].unit_m, 0.75);
    let pat = dir.path().join("替换.pat");
    fs::write(&pat, ONE)?;
    let (drag, step) = release(&mut doc, view, &pat)?;
    drag.apply(&mut doc, view, ready(step))?;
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

#[test]
fn section_material_pick_one_then_face_survives_reopen_and_append() -> Result<()> {
    let path = Path::new("examples/section-demo.usda");
    let mut doc = Usd.open(path)?;
    let camera = doc
        .views()
        .initial(Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.6), None)?;
    let p = camera.matrix(1.6).project_point3(Vec3::X * (-0.4));
    let pixel = [(p.x + 1.) * 640., (1. - p.y) * 400.];
    let slot = doc.material_slot(0)?;
    for (brush, n) in [(Brush::Region, 1), (Brush::Face, 3)] {
        let mut scene = doc.drop_scene()?;
        let hit = scene.pick(camera, [1280, 800], pixel)?;
        assert!(brush.apply(hit, scene, &mut doc, slot)?);
        assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], n);
    }
    for (redo, n) in [(false, 1), (true, 3)] {
        Transforms.replay_with(&mut doc.world, redo, |_, _| Ok(()))?;
        assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], n);
    }
    let temp = tempfile::tempdir()?;
    let saved = temp.path().join("材质绑定.usdz");
    doc.export_snapshot(None)?.save(&saved)?;
    let mut other = Usd.open(path)?;
    other.append(Usd.open(&saved)?)?;
    let file = temp.path().join("追加.usdc");
    other.export_snapshot(None)?.save(&file)?;
    let mut joined = Usd.open(&file)?;
    let index = joined.material_slot(1)?;
    assert_ne!(index, joined.material_slot(0)?);
    let scope = joined.shot_visibility(None)?.unwrap();
    let caps = scope.caps(&joined.world)?;
    assert_eq!(caps.0.len(), 3);
    assert!(
        caps.0
            .iter()
            .all(|cap| cap.geometry.0[0].material == Some(index))
    );
    Ok(())
}
