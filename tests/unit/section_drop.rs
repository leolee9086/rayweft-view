//! 无窗口：通过 USD 读入真正的方管，后台任务、交互层和历史都使用产品入口。
use super::*;
use egui::{Event, Shape};
use glam::Vec3;
use rayweft_view::{
    archive::Usd,
    clipping::slice::Face,
    import::ModelFormat,
    transforms::{CameraEdit, Transforms},
};
use std::fs;

#[path = "../formats/section_fixture.rs"]
mod model;

#[path = "section_picture.rs"]
mod picture;

const FACE: Face = Face {
    volume: 0,
    axis: 2,
    upper: false,
};
const RIM: [f32; 2] = [475., 300.];
const HOLE: [f32; 2] = [400., 300.];
const ONE: &str = ";%UNITS=M
*横线,单项
0,0,0,0,0.2";
const LIB: &str = ";%UNITS=CM
*坏条目
损坏
*竖线
90,0,0,0,20
*横线
0,0,0,0,20";

fn scene(root: &Path) -> Result<(Document, View)> {
    let path = root.join("方管.usda");
    model::fixture(&path)?;
    let mut doc = Usd.open(&path)?;
    let camera = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(-Vec3::Z * 6., Vec3::ZERO)?
        .with_vertical_fov(90.)?;
    Transforms.attach_camera(&mut doc.world, camera);
    let frame = doc.views().shot(1)?;
    Transforms.edit_camera(&mut doc.world, CameraEdit::Clips(frame.clips().clone()))?;
    Ok((
        doc,
        View {
            camera,
            size: [800, 600],
        },
    ))
}

fn release(doc: &mut Document, view: View, path: &Path) -> Result<(Drag, Update)> {
    let mut drag = Drag::new(1, path.to_owned(), Source::Pat, doc)?;
    let end = Sample { view, pixel: RIM };
    drag.release(end);
    let reply = drag.start(end).unwrap()();
    let next = drag.receive(reply, Ok(end))?;
    Ok((drag, next))
}

#[test]
fn release_beats_an_inflight_hole_and_a_late_cancel_cannot_reopen() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut doc, view) = scene(temp.path())?;
    let path = temp.path().join("甲.PAT");
    let mut state = State::default();
    let hole = Sample { view, pixel: HOLE };
    let end = Sample { view, pixel: RIM };
    state.begin(Drag::new(1, path.clone(), Source::Pat, &mut doc)?);
    let old = state.generation;
    let old_task = state.drag.as_mut().unwrap().start(end).unwrap();
    state.drag = None;
    assert!(!state.accepts(old));
    state.begin(Drag::new(1, path.clone(), Source::Pat, &mut doc)?);
    let (preview, library) = old_task().outcome?;
    assert!(library.is_none() && preview.mask[(475, 300)].a() > 0);
    assert!(!state.accepts(old) && state.accepts(state.generation));
    let mut drag = state.drag.take().unwrap();
    let worker = drag.start(hole).unwrap();
    drag.release(end);
    assert!(drag.start(end).is_none());
    let late = worker();
    assert!(late.outcome.is_err());
    assert!(matches!(drag.receive(late,Ok(end))?,Update::Retry(s) if s==end));
    fs::write(&path, ONE)?;
    let reply = drag.start(end).unwrap()();
    assert!(matches!(drag.receive(reply, Ok(end))?, Update::Apply(0)));
    assert!(drag.apply(&mut doc, view, 0)?.contains("横线"));
    let (again, _) = release(&mut doc, view, &path)?;
    assert!(again.apply(&mut doc, view, 0)?.contains("已使用"));
    Transforms.replay_with(&mut doc.world, false, |_, _| Ok(()))?;
    assert!(
        doc.section(None, FACE)?
            .write_svg(Vec::new())?
            .fills
            .is_empty()
    );
    Transforms.replay_with(&mut doc.world, true, |_, _| Ok(()))?;
    assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], 1);
    Ok(())
}

#[test]
fn preview_keeps_hole_tracks_the_lens_and_shares_only_the_same_projection() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut doc, view) = scene(temp.path())?;
    let mut drag = Drag::new(1, temp.path().join("不存在.pat"), Source::Pat, &mut doc)?;
    let mut previous = None;
    for (view, pixel) in [
        (view, RIM),
        (view, [325., 300.]),
        (
            View {
                camera: view.camera.with_vertical_fov(60.)?,
                ..view
            },
            [530., 300.],
        ),
    ] {
        let s = Sample { view, pixel };
        let reply = drag.start(s).unwrap()();
        assert!(matches!(drag.receive(reply, Ok(s))?, Update::Show));
        assert!(drag.start(s).is_none());
        let mask = &drag.preview.as_ref().unwrap().mask;
        assert_eq!(mask[(400, 300)].a(), 0);
        assert_eq!(mask[(760, 300)].a(), 0);
        assert_eq!(mask[(pixel[0] as usize, 300)].a(), 157);
        if let Some(last) = &previous {
            assert_eq!(Arc::ptr_eq(last, mask), pixel[0] < 400.);
        }
        previous = Some(mask.clone());
    }
    let outside = Sample {
        view,
        pixel: [790., 300.],
    };
    let task = drag.start(outside).unwrap();
    assert!(matches!(
        drag.receive(task(), Ok(outside))?,
        Update::Hint(_)
    ));
    let hole = Sample { view, pixel: HOLE };
    let next = Sample { view, pixel: RIM };
    let task = drag.start(hole).unwrap();
    assert!(matches!(drag.receive(task(),Ok(next))?,Update::Retry(s) if s==next));
    // 两次唤醒之间回到孔上：不能把刚刚丢弃的结果误当成已显示。
    let task = drag.start(hole).expect("折返也应重新求交");
    assert!(matches!(drag.receive(task(), Ok(hole))?, Update::Hint(_)));
    let task = drag.start(next).unwrap();
    assert!(matches!(drag.receive(task(), Ok(next))?, Update::Show));
    assert!(release(&mut doc, view, &drag.path).is_err());
    Ok(())
}

#[test]
fn changed_camera_filter_or_invalid_selection_never_writes_history() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut doc, view) = scene(temp.path())?;
    let path = temp.path().join("库.pat");
    fs::write(&path, LIB)?;
    let (drag, _) = release(&mut doc, view, &path)?;
    assert!(
        drag.apply(
            &mut doc,
            View {
                size: [1600, 1200],
                ..view
            },
            1
        )
        .is_err()
    );
    let (drag, _) = release(&mut doc, view, &path)?;
    assert!(
        drag.apply(
            &mut doc,
            View {
                camera: view.camera.with_vertical_fov(60.)?,
                ..view
            },
            1
        )
        .is_err()
    );
    let (drag, _) = release(&mut doc, view, &path)?;
    assert!(drag.apply(&mut doc, view, 0).is_err());
    let (drag, _) = release(&mut doc, view, &path)?;
    let other = doc.views().shot(2)?;
    Transforms.edit_camera(&mut doc.world, CameraEdit::Bookmark(other))?;
    assert!(drag.apply(&mut doc, view, 1).is_err());
    assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], 0);
    Ok(())
}

fn frame(
    ctx: &egui::Context,
    overlay: &mut Overlay,
    view: View,
    events: Vec<Event>,
) -> egui::FullOutput {
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.))),
        events,
        ..Default::default()
    };
    raw.viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(2.);
    ctx.run_ui(raw, |root| {
        egui::Area::new("toolbar".into())
            .fixed_pos(egui::pos2(70., 40.))
            .show(root.ctx(), |ui| {
                ui.label("工具");
            });
        overlay.paint(root.ctx(), Some((view.camera, view.size)));
    })
}

fn button(output: &egui::FullOutput, text: &str) -> Pos2 {
    fn locate(s: &Shape, text: &str) -> Option<Pos2> {
        match s {
            Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
            Shape::Vec(v) => v.iter().find_map(|s| locate(s, text)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|s| locate(&s.shape, text).filter(|p| s.clip_rect.contains(*p)))
        .unwrap_or_else(|| panic!("找不到按钮：{text}"))
}

#[test]
fn library_click_cancel_escape_and_reopen_without_the_original_file() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut doc, view) = scene(temp.path())?;
    let path = temp.path().join("多图案.pat");
    fs::write(&path, LIB)?;
    let (drag, update) = release(&mut doc, view, &path)?;
    assert!(matches!(update, Update::Choose));
    let Stage::Choose(lib) = &drag.stage else {
        panic!()
    };
    fs::remove_file(&path)?;
    for label in ["取消", "Escape", "竖线"] {
        let ctx = egui::Context::default();
        let mut overlay = Overlay::default();
        let preview = drag.preview.as_ref().unwrap();
        assert!(overlay.show(&ctx, preview));
        assert!(!overlay.show(&ctx, preview));
        let _ = frame(&ctx, &mut overlay, view, vec![]);
        let out = frame(&ctx, &mut overlay, view, vec![]);
        let tool = button(&out, "工具");
        assert!(over_panel(&ctx, [tool.x * 2., tool.y * 2.]));
        assert!(!over_panel(&ctx, [tool.x, tool.y]));
        assert!(!over_panel(&ctx, RIM));
        overlay.names = lib.names.clone();
        let _ = frame(&ctx, &mut overlay, view, vec![]);
        let _ = frame(&ctx, &mut overlay, view, vec![]);
        let out = frame(&ctx, &mut overlay, view, vec![]);
        assert!(overlay.modal());
        if label == "Escape" {
            let _ = frame(
                &ctx,
                &mut overlay,
                view,
                vec![Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
            );
        } else {
            let pos = button(&out, label);
            let click = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            };
            let _ = frame(
                &ctx,
                &mut overlay,
                view,
                vec![Event::PointerMoved(pos), click(true)],
            );
            let _ = frame(&ctx, &mut overlay, view, vec![click(false)]);
        }
        let selected = overlay.selected.take().expect("应产生明确的选择或取消");
        assert_eq!(selected, (label == "竖线").then_some(1));
        assert_eq!(doc.export_snapshot(None)?.summary()["section_fills"], 0);
        if let Some(i) = selected {
            drag.apply(&mut doc, view, i)?;
            break;
        }
    }
    let saved = temp.path().join("重开.usdz");
    doc.export_snapshot(None)?.save(&saved)?;
    let mut reopened = Usd.open(&saved)?;
    let mut svg = vec![];
    let report = reopened.section(None, FACE)?.write_svg(&mut svg)?;
    assert_eq!(report.holes, 1);
    assert_eq!(report.fills.len(), 1);
    assert_eq!(report.fills[0].name, "竖线");
    assert_eq!(report.fills[0].unit_m, 0.01);
    assert!(report.fills[0].strokes > 0);
    Ok(())
}

#[test]
fn bundled_scene_picks_three_distinct_regions_and_reprojects_the_saved_fill() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut doc = Usd.open(&dir.join("section-demo.usda"))?;
    let path = dir.join("section-demo.pat");
    let camera = doc
        .views()
        .initial(Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.6), None)?;
    let view = View {
        camera,
        size: [1280, 800],
    };
    let face = Face {
        upper: true,
        ..FACE
    };
    // 从渲染器的投影矩阵独立算出像素，避免逆算和正算共享同一处符号错误。
    let project = |x: f32| {
        let p = camera.matrix(1.6).project_point3(Vec3::X * x);
        [(p.x + 1.) * 640., (1. - p.y) * 400.]
    };
    let xs = [-0.4, 4., 2.5, -2., 3.3];
    for (choice, x) in xs[..3].iter().enumerate() {
        let mut drag = Drag::new(1, path.clone(), Source::Pat, &mut doc)?;
        let s = Sample {
            view,
            pixel: project(*x),
        };
        drag.release(s);
        let reply = drag.start(s).unwrap()();
        assert!(matches!(drag.receive(reply, Ok(s))?, Update::Choose));
        let mask = &drag.preview.as_ref().unwrap().mask;
        for (i, point) in xs.iter().enumerate() {
            let [px, py] = project(*point);
            assert_eq!(mask[(px as usize, py as usize)].a() > 0, i == choice);
        }
        drag.apply(&mut doc, view, [0, 2, 3][choice])?;
    }
    let mut before = vec![];
    let report = doc.section(None, face)?.write_svg(&mut before)?;
    assert_eq!(
        (report.regions, report.holes, report.fills.len()),
        (3, 2, 3)
    );
    let mut stats: Vec<_> = report.fills.iter().map(|h| (h.strokes, h.dots)).collect();
    stats.sort_unstable();
    assert_eq!(stats, [(16, 0), (121, 102), (128, 0)]);
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("试放.usdc");
    let mut saved = doc.export_snapshot(None)?;
    saved.set_view(camera.with_vertical_fov(75.)?, 1.5)?;
    saved.save(&file)?;
    let mut after = vec![];
    Usd.open(&file)?
        .section(None, face)?
        .write_svg(&mut after)?;
    assert_eq!(String::from_utf8(before)?, String::from_utf8(after)?);
    Ok(())
}

#[test]
fn oblique_preview_clips_against_the_camera_near_plane() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut doc, view) = scene(temp.path())?;
    let oblique = view
        .camera
        .look_at(Vec3::new(-4., 0., -4.), Vec3::ZERO)?
        .with_near_clip(5.65)?;
    let section = doc.section(None, FACE)?;
    let mask = mask::raster(
        View {
            camera: oblique,
            ..view
        },
        section.frame,
        &section
            .instances
            .iter()
            .find(|p| !p.regions.is_empty())
            .unwrap()
            .regions[0],
    )?;
    for (x, lit) in [(-1.5, false), (0., false), (1.5, true)] {
        let p = oblique.matrix(4. / 3.).project_point3(Vec3::X * x);
        let pixel = mask.pixel(((p.x + 1.) * 400.) as u32, 300).unwrap();
        assert_eq!(pixel.alpha() > 0, lit);
    }
    Ok(())
}

#[test]
fn legacy_library_and_unicode_files_apply_the_same_region_and_survive_reopen() -> Result<()> {
    // 独立字节样本：GBK 的中文名和备注，GB18030 四字节扩展汉字。
    let gbk = b";%UNITS=CM\r\n*\xba\xe1\xce\xc6,\xcb\xb5\xc3\xf7\r\n0,0,0,0,20\r\n*\xca\xfa\xcf\xdf\r\n90,0,0,0,20";
    let text = ";%UNITS=CM\r\n*横纹,说明\r\n0,0,0,0,20\r\n*竖线\r\n90,0,0,0,20";
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("中文库.PAT");
    let mut expected = Vec::new();
    for bytes in [
        text.as_bytes().to_vec(),
        format!("\u{feff}{text}").into_bytes(),
        format!("\u{feff}{text}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect(),
        format!("\u{feff}{text}")
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect(),
        gbk.to_vec(),
    ] {
        fs::write(&path, &bytes)?;
        let model = tempfile::tempdir_in(temp.path())?;
        let (mut doc, view) = scene(model.path())?;
        let (drag, step) = release(&mut doc, view, &path)?;
        assert!(matches!(step, Update::Choose));
        let Stage::Choose(lib) = &drag.stage else {
            panic!("未进入选库")
        };
        assert_eq!(lib.source, text);
        assert_eq!(&*lib.names, ["横纹", "竖线"]);
        drag.apply(&mut doc, view, 1)?;
        assert_eq!(fs::read(&path)?, bytes);
        let mut svg = Vec::new();
        let report = doc.section(None, FACE)?.write_svg(&mut svg)?;
        assert_eq!(report.fills[0].name, "竖线");
        assert_eq!(report.fills[0].unit_m, 0.01);
        assert!(report.fills[0].strokes > 0);
        if expected.is_empty() {
            expected = svg;
        } else {
            assert_eq!(expected, svg);
        }
    }
    let (mut doc, view) = scene(temp.path())?;
    fs::write(&path, b"*\x95\x32\x82\x36\r\n0,0,0,0,200")?;
    let (drag, step) = release(&mut doc, view, &path)?;
    assert!(matches!(step, Update::Apply(0)));
    drag.apply(&mut doc, view, 0)?;
    let saved = temp.path().join("扩展字.usdz");
    doc.export_snapshot(None)?.save(&saved)?;
    fs::remove_file(path)?;
    let report = Usd
        .open(&saved)?
        .section(None, FACE)?
        .write_svg(Vec::new())?;
    assert_eq!(report.fills[0].name, "𠀀");
    assert!(report.fills[0].strokes > 0);
    Ok(())
}

#[test]
fn ambiguous_legacy_name_needs_exact_file_evidence_and_no_bom() -> Result<()> {
    let temp = tempfile::tempdir()?;
    // CB AE 同时是 GBK 的“水”和 UTF-8 的 U+02EE，不能仅凭解码成功判断。
    let bytes = b"*\xcb\xae,SC\n0,0,0,0,20\n*\n";
    for (file, expected) in [
        ("水.pat", "水"),
        ("水 (12).pat", "水"),
        ("水 (墙).pat", "\u{02ee}"),
        ("水波.pat", "\u{02ee}"),
        ("a.pat", "\u{02ee}"),
    ] {
        let path = temp.path().join(file);
        fs::write(&path, bytes)?;
        let lib = Library::load(&path)?;
        assert_eq!(lib.compile(0)?.name(), expected);
        assert_eq!(Pattern::parse(&lib.source, None, None)?.name(), expected);
    }
    let path = temp.path().join("水.pat");
    fs::write(&path, [b"\xef\xbb\xbf".as_slice(), bytes].concat())?;
    assert_eq!(Library::load(&path)?.compile(0)?.name(), "\u{02ee}");
    fs::write(&path, "*\u{02ee}\n0,0,0,0,20\n*B\n0,0,0,0,50")?;
    assert_eq!(Library::load(&path)?.compile(0)?.name(), "\u{02ee}");
    Ok(())
}

#[test]
fn damaged_or_oversized_pat_never_reaches_selection_or_changes_the_drawing() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("库.pat");
    let (mut doc, view) = scene(temp.path())?;
    fs::write(&path, ONE)?;
    release(&mut doc, view, &path)?.0.apply(&mut doc, view, 0)?;
    let mut expected = Vec::new();
    doc.section(None, FACE)?.write_svg(&mut expected)?;
    for bytes in [
        b"*ok\n0,0,0,0,200;\x81".as_slice(),
        b"\xef\xbb\xbf*\xc7\xbd\xcc\xe5\n0,0,0,0,200",
        b"\xff\xfe*\0x",
        b"\xfe\xff\xd8\0",
        b"*x\0y\n0,0,0,0,200",
    ] {
        fs::write(&path, bytes)?;
        assert!(release(&mut doc, view, &path).is_err());
    }
    let mut full = b"*ok\n0,0,0,0,200;".to_vec();
    full.resize(Pattern::MAX_BYTES, b'x');
    fs::write(&path, &full)?;
    Library::load(&path)?.compile(0)?;
    full.push(0x81);
    fs::write(&path, &full)?;
    let err = model_io::read_pat(&path).unwrap_err();
    assert!(err.to_string().contains("4 MiB"));
    // 原文件不超限，但转为 UTF-8 后超限；拒绝写入无法重开的档案。
    fs::write(&path, b"\xd6\xd0".repeat(Pattern::MAX_BYTES / 2))?;
    assert!(matches!(Library::load(&path), Err(e) if e.to_string().contains("4 MiB")));
    let mut actual = Vec::new();
    doc.section(None, FACE)?.write_svg(&mut actual)?;
    assert_eq!(expected, actual);
    Ok(())
}

#[test]
fn multiple_files_are_not_repeated_replacements() {
    let mut batch = Batch::default();
    for first in [true, false] {
        batch.hover(Path::new(if first { "a.pat" } else { "b.usd" }), None);
        batch.hover(Path::new("c.pat"), None);
        assert!(batch.ours);
        assert!(!batch.drop_one());
        assert!(!batch.drop_one());
        assert!(!batch.ours);
        batch.hover(Path::new("c.pat"), None);
        assert!(batch.drop_one());
    }
    assert!(batch.drop_one());
}
