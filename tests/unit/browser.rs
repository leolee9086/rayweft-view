use super::*;
use anyhow::anyhow;

#[test]
fn preview_is_centered_in_a_stable_square_slot() {
    let slot = egui::Rect::from_min_size(egui::pos2(8., 16.), egui::Vec2::splat(66.));
    for (source, expected) in [
        ([132., 66.], [66., 33.]),
        ([66., 132.], [33., 66.]),
        ([132., 132.], [66., 66.]),
    ] {
        let rect = preview_rect(slot, source.into());
        assert_eq!(rect.center(), slot.center());
        assert_eq!(rect.size(), expected.into());
    }
}

#[test]
fn directory_and_apply_requests_are_independent() {
    let mut browser = Browser::default();
    browser.list(false);
    browser.apply("studio", "2k").unwrap();
    assert!(browser.apply("another", "1k").is_err());

    let requests = browser.take_requests();
    assert_eq!(requests.len(), 2);
    assert!(matches!(&requests[0], Request::List { refresh: false, .. }));
    assert!(matches!(
        &requests[1],
        Request::Apply { name, resolution, .. } if name == "studio" && resolution == "2k"
    ));
    assert!(browser.take_requests().is_empty());

    let apply_id = requests[1].id();
    let map = browser
        .reply(None, apply_id, Err(anyhow!("解码失败")))
        .unwrap();
    assert_eq!(browser.history.back().unwrap().state, Phase::Pending);
    browser.finish(apply_id, map.map(|_| Phase::Applied));
    assert_eq!(browser.history.back().unwrap().state, Phase::Failed);
    assert_eq!(browser.list_request, Some(requests[0].id()));
}

#[test]
fn thumbnail_requests_are_bounded_and_do_not_block_apply() {
    let mut browser = Browser::default();
    let first = Entry::new("first", "first", "first", None);
    let second = Entry::new("second", "second", "second", None);

    browser.thumbnail(&first);
    browser.thumbnail(&second);
    browser.apply("first", "4k").unwrap();

    let requests = browser.take_requests();
    assert_eq!(requests.len(), 2);
    assert!(matches!(&requests[0], Request::Thumb { .. }));
    assert!(matches!(&requests[1], Request::Apply { .. }));

    let first_id = requests[0].id();
    browser.reply(None, first_id, Err(anyhow!("预览暂不可用")));
    assert!(browser.failed.contains("first"));

    browser.thumbnail(&second);
    let requests = browser.take_requests();
    assert_eq!(requests.len(), 1);
    assert!(matches!(
        &requests[0],
        Request::Thumb { entry, .. } if entry.id == "second"
    ));
}

#[test]
fn stale_thumbnail_reply_does_not_finish_current_request() {
    let mut browser = Browser::default();
    browser.thumbnail(&Entry::new("old", "old", "old", None));
    let old = browser.take_requests().pop().unwrap();
    let old_id = old.id();
    browser.thumbnail_request = None;
    browser.thumbnail(&Entry::new("current", "current", "current", None));
    let current_id = browser.thumbnail_request.as_ref().unwrap().0;

    browser.reply(None, old_id, Err(anyhow!("旧预览失败")));

    assert_eq!(browser.thumbnail_request.as_ref().unwrap().0, current_id);
    assert!(!browser.failed.contains("current"));
}

#[test]
fn failed_directory_can_retry_without_clearing_apply_state() {
    let mut browser = Browser::default();
    browser.list(false);
    let first = browser.take_requests().pop().unwrap();
    browser.apply("studio", "1k").unwrap();
    let apply = browser.take_requests().pop().unwrap();

    browser.reply(None, first.id(), Err(anyhow!("网络不可用")));
    assert!(browser.list_error.is_some());
    assert_eq!(browser.apply_request, Some(apply.id()));
    browser.list(true);

    let retry = browser.take_requests().pop().unwrap();
    assert!(matches!(retry, Request::List { refresh: true, .. }));
}

fn sample_map() -> Panorama {
    let dir = tempfile::tempdir_in("target").unwrap();
    let path = dir.path().join("光照.hdr");
    image::Rgb32FImage::from_pixel(8, 4, image::Rgb([2., 0.25, 0.5]))
        .save(&path)
        .unwrap();
    Panorama::load(&path).unwrap()
}

#[test]
fn drop_only_routes_panorama_files_and_decodes_both_formats() -> Result<()> {
    use winit::event::WindowEvent::{DroppedFile, HoveredFile};
    let dir = tempfile::tempdir_in("target")?;
    let mut b = Browser::default();
    for ext in ["HdR", "EXR"] {
        let path = dir.path().join(format!("天空.{ext}"));
        image::Rgb32FImage::from_pixel(8, 4, image::Rgb([1., 0.2, 0.5])).save(&path)?;
        assert!(dropped(&HoveredFile(path.clone())).is_none());
        let event = DroppedFile(path.clone());
        assert_eq!(dropped(&event), Some(path.as_path()));
        b.local(dropped(&event).unwrap().to_owned());
        let work = b.take_requests().pop().unwrap();
        let id = work.id();
        let map = b
            .reply(None, id, work.fetch(&Catalog::default()))
            .unwrap()?;
        assert_eq!(map.name, format!("天空.{ext}"));
        assert_eq!(b.history.back().unwrap().state, Phase::Pending);
        assert_ne!(b.current, Some(id));
        b.finish(id, Ok(Phase::Configured));
        assert_eq!(b.current, Some(id));
    }
    for other in ["a.hdr.png", "a.ies", "a.pat", "a.usdz", "a.glb", "a"] {
        assert!(dropped(&DroppedFile(other.into())).is_none());
    }
    Ok(())
}

#[test]
fn delayed_online_sky_cannot_replace_a_drop_or_light_edit() {
    let mut b = Browser::default();
    let map = sample_map();
    let online = b.apply("studio", "2k").unwrap();
    b.local("first.hdr".into());
    let first = b.apply_request.unwrap();
    b.local("second.exr".into());
    b.local("last.hdr".into());
    let latest = b.apply_request.unwrap();
    assert_eq!(b.take_requests().len(), 2); // 只启动一个网络请求和一个本地解码。
    assert!(b.reply(None, first, Err(anyhow!("旧文件错误"))).is_none());
    let pending = b.take_requests();
    assert!(
        matches!(pending.as_slice(), [Request::Local { id, path }] if *id==latest && path.ends_with("last.hdr"))
    );
    assert!(
        b.reply(None, latest, Ok(Reply::Map(map.clone())))
            .unwrap()
            .is_ok()
    );
    b.finish(latest, Ok(Phase::Applied));
    assert!(b.reply(None, online, Ok(Reply::Map(map.clone()))).is_none());
    assert_eq!(b.current, Some(latest));
    assert!(
        b.history
            .iter()
            .take(3)
            .all(|r| r.state == Phase::Superseded)
    );
    let editing = b.apply("studio", "1k").unwrap();
    b.supersede();
    assert!(b.reply(None, editing, Ok(Reply::Map(map))).is_none());
    assert_eq!(b.history.back().unwrap().state, Phase::Superseded);
    assert_eq!(b.current, Some(latest));
    assert!(b.can_apply());
}

#[test]
fn rebuilding_previous_light_does_not_consume_another_request() {
    let mut b = Browser::default();
    let map = sample_map();
    let first = b.apply("first", "1k").unwrap();
    b.reply(None, first, Ok(Reply::Map(map.clone())))
        .unwrap()
        .unwrap();
    b.finish(first, Ok(Phase::Configured));
    for _ in 0..18 {
        let next = b.apply("other", "1k").unwrap();
        b.restored(&Ok(Phase::Applied));
        assert_eq!(b.history.front().unwrap().state, Phase::Applied);
        assert_eq!(b.apply_request, Some(next));
        b.reply(None, next, Ok(Reply::Map(map.clone())))
            .unwrap()
            .unwrap();
        b.finish(next, Err(anyhow!("提交失败")));
        assert_eq!(b.current, Some(first));
        assert_eq!(b.history.back().unwrap().state, Phase::Failed);
    }
    assert_eq!(b.history.len(), 16);
    assert_eq!(b.history.front().unwrap().request, first);
}

#[test]
#[ignore = "需要硬件光追；无窗口"]
fn switching_sky_commits_to_the_same_active_or_detached_trace() -> Result<()> {
    use rayweft_view::{
        archive::Usd, camera::Orbit, device, environment::Lighting, import::ModelFormat,
        materials::Bridge, trace::Trace,
    };
    let path = std::path::Path::new("examples/section-demo.usda");
    let mut doc = Usd.open(path)?;
    let mesh = doc.extract()?;
    let camera = Orbit::fit(mesh.min, mesh.max, 1.);
    let native = doc.active_snapshot().expect("原生示例");
    let mut browser = Browser::default();
    let first = Lighting::new(sample_map());
    assert_eq!(
        window::submit_lighting(None, None, &mut doc.world, &first)?,
        Phase::Configured
    );
    let size = [128, 128];
    let mut trace = Trace::open_asset(
        device::open(device::Workload::Trace, None, |_| {})?,
        path,
        camera,
        size,
        Some(&native),
    )?;
    Bridge::default().start(1, &mut doc.world, &mut trace)?;
    // 先渲染工作室，再依次切换两张真实文件。在同一个 GPU 场景里检验首帧而不是重开文件。
    trace.core.render(1, |_, _| {});
    let dir = tempfile::tempdir_in("target")?;
    for (detached, file, rgb) in [
        (false, "红.hdr", [2_f32, 0.25, 0.5]),
        (true, "蓝.exr", [0.125, 0.25, 2.]),
    ] {
        let path = dir.path().join(file);
        image::Rgb32FImage::from_pixel(8, 4, image::Rgb(rgb)).save(&path)?;
        browser.local(path);
        let work = browser.take_requests().pop().unwrap();
        let id = work.id();
        let map = browser
            .reply(None, id, work.fetch(&Catalog::default()))
            .unwrap()?;
        let lighting = Lighting::new(map);
        if detached {
            trace.park_targets()?;
        }
        let slots = if detached {
            (None, Some(&mut trace))
        } else {
            (Some(&mut trace), None)
        };
        let result = window::submit_lighting(slots.0, slots.1, &mut doc.world, &lighting);
        assert_eq!(browser.history.back().unwrap().state, Phase::Pending);
        browser.finish(id, result);
        let receipt = browser.history.back().unwrap();
        assert_eq!(receipt.state, Phase::Applied, "{:?}", receipt.error);
        assert_eq!(browser.current, Some(id));
        trace.update(camera, size)?;
        let mut reset = false;
        trace
            .core
            .render_with_inputs(1, None, |_, frame| reset = frame.reset);
        let raw = trace.core.read_hdr()?;
        let (pixels, remainder) = raw.as_chunks::<3>();
        assert!(remainder.is_empty());
        assert_eq!(pixels.len(), (size[0] * size[1]) as usize);
        println!("{file} 首帧背景 {:?}，历史重置 {reset}", pixels[0]);
        assert!(reset);
        assert_eq!(pixels[0], rgb);
        assert!(pixels.iter().any(|p| *p != rgb));
    }
    Ok(())
}

fn frame(ctx: &egui::Context, b: &mut Browser, events: Vec<egui::Event>) -> egui::FullOutput {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(550., 760.),
        )),
        events,
        ..Default::default()
    };
    ctx.run_ui(raw, |ui| b.show(ui))
}

fn click(ctx: &egui::Context, b: &mut Browser, label: &str) {
    use egui::{Event, PointerButton, epaint::Shape};
    fn center(s: &Shape, label: &str) -> Option<egui::Pos2> {
        match s {
            Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect().center()),
            Shape::Vec(v) => v.iter().find_map(|s| center(s, label)),
            _ => None,
        }
    }
    let out = frame(ctx, b, vec![]);
    let pos = out
        .shapes
        .iter()
        .find_map(|s| center(&s.shape, label).filter(|p| s.clip_rect.contains(*p)))
        .unwrap_or_else(|| panic!("没有按钮 {label}"));
    for pressed in [true, false] {
        frame(
            ctx,
            b,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
}

#[test]
fn slow_list_preview_page_switch_close_and_apply_share_one_session() -> Result<()> {
    let mut b = Browser::default();
    let ctx = egui::Context::default();
    frame(&ctx, &mut b, vec![]);
    let list = b.take_requests().pop().unwrap();
    for _ in 0..4 {
        frame(&ctx, &mut b, vec![]);
    }
    assert!(b.take_requests().is_empty());
    let items = (0..9)
        .map(|i| Entry::new(format!("sky{i}"), format!("Sky {i}"), "studio", None))
        .collect();
    b.reply(None, list.id(), Ok(Reply::List(items)));
    frame(&ctx, &mut b, vec![]);
    let old = b.take_requests().pop().unwrap();
    click(&ctx, &mut b, "下一页");
    assert_eq!(b.page, 1);
    assert!(b.take_requests().is_empty());
    click(&ctx, &mut b, "4k");
    click(&ctx, &mut b, "下载并应用");
    let work = b.take_requests().pop().unwrap();
    assert!(
        matches!(&work, Request::Apply{name,resolution,..} if name=="sky4" && resolution=="4k")
    );
    b.release_textures();
    let second = egui::Context::default();
    frame(&second, &mut b, vec![]);
    assert!(b.take_requests().is_empty());
    let preview = || Reply::Thumb(egui::ColorImage::filled([8, 4], egui::Color32::WHITE));
    b.reply(Some(&second), old.id(), Ok(preview()));
    assert!(b.images.is_empty());
    frame(&second, &mut b, vec![]);
    let thumb = b.take_requests().pop().unwrap();
    assert!(matches!(&thumb,Request::Thumb{entry,..} if entry.id=="sky4"));
    b.reply(Some(&second), thumb.id(), Ok(preview()));
    assert!(b.images.contains_key("sky4"));
    let map = b
        .reply(None, work.id(), Ok(Reply::Map(sample_map())))
        .unwrap()?;
    assert_eq!(map.name, "光照.hdr");
    b.finish(work.id(), Ok(Phase::Applied));
    assert_eq!(b.current, Some(work.id()));
    Ok(())
}

#[test]
fn saved_sky_survives_a_new_document_without_its_source() -> Result<()> {
    use rayweft_view::{archive::Usd, environment::Lighting, import::ModelFormat};
    let dir = tempfile::tempdir_in("target")?;
    let source = dir.path().join("窗边太阳.hdr");
    image::Rgb32FImage::from_pixel(8, 4, image::Rgb([16_f32, 0.25, 2.])).save(&source)?;
    let mut sky = Lighting::new(Panorama::load(&source)?);
    sky.ev = -1.5;
    sky.yaw = 72.;
    sky.key = 2.;
    sky.background_ev = 0.75;
    let mut doc = Usd.open(std::path::Path::new("examples/section-demo.usda"))?;
    window::submit_lighting(None, None, &mut doc.world, &sky)?;
    let archive = dir.path().join("场景.usdz");
    let snapshot = doc.export_snapshot(None)?;
    drop(doc);
    std::fs::remove_file(source)?;
    snapshot.save(&archive)?;
    let moved = tempfile::tempdir_in("target")?;
    let new_path = moved.path().join("独立场景.usdz");
    std::fs::rename(archive, &new_path)?;
    let report = Usd.open(&new_path)?.export_snapshot(None)?.summary();
    assert_eq!(report["environment"]["yaw"], 72., "重开丢失天球：{report}");
    Ok(())
}

#[test]
fn replacing_document_retires_sky_but_releases_decoding_slot() {
    let mut b = Browser::default();
    b.local("old.hdr".into());
    let old = b.take_requests().pop().unwrap().id();
    b.replace_document();
    b.local("new.exr".into());
    assert!(b.take_requests().is_empty());
    assert!(b.reply(None, old, Ok(Reply::Map(sample_map()))).is_none());
    assert_eq!(b.history.front().unwrap().state, Phase::Superseded);
    let next = b.take_requests().pop().unwrap().id();
    b.reply(None, next, Ok(Reply::Map(sample_map())))
        .unwrap()
        .unwrap();
    b.finish(next, Ok(Phase::Applied));
    assert_eq!(b.current, Some(next));
    b.replace_document();
    assert!(b.current.is_none());
}

#[test]
fn invalid_sun_cannot_replace_committed_sky() -> Result<()> {
    use rayweft_view::environment::Lighting;
    let mut w = bevy_ecs::world::World::default();
    let mut sky = Lighting::new(sample_map());
    sky.key = 2.;
    window::submit_lighting(None, None, &mut w, &sky)?;
    sky.key = f32::NAN;
    assert!(window::submit_lighting(None, None, &mut w, &sky).is_err());
    assert_eq!(w.resource::<Lighting>().key, 2.);
    Ok(())
}
