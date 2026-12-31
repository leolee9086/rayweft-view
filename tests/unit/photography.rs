use super::{Controls, ExposureField, Settings, ShotClock};
use anyhow::Result;
use egui::{Context, Event, FullOutput, Pos2, RawInput, Rect, Shape, Ui, vec2};
use rayweft_view::camera::{Exposure, ExposureMode, Orbit};
use rayweft_view::transforms::CameraEdit;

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

// 只给 egui 帧注入事件，不依赖桌面焦点或系统键鼠；与摄影面板一样放进工具窗。
fn frame(
    ctx: &Context,
    [w, h, dpi]: [f32; 3],
    events: Vec<Event>,
    mut draw: impl FnMut(&mut Ui),
) -> FullOutput {
    let mut raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, h))),
        system_theme: Some(egui::Theme::Light),
        events,
        ..Default::default()
    };
    raw.viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(dpi);
    crate::ui_frame::run(ctx, raw, |root| crate::panel::tool_panel(root, &mut draw))
}

fn texts(output: &FullOutput) -> Vec<(String, Rect)> {
    fn collect(shape: &Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
        match shape {
            Shape::Text(text) => {
                let rect = text.visual_bounding_rect();
                if clip.contains(rect.center()) {
                    out.push((text.galley.text().to_owned(), rect));
                }
            }
            Shape::Vec(group) => {
                for shape in group {
                    collect(shape, clip, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for shape in &output.shapes {
        collect(&shape.shape, shape.clip_rect, &mut out);
    }
    out
}

fn label(output: &FullOutput, text: &str) -> Rect {
    texts(output)
        .into_iter()
        .find(|(t, _)| t.contains(text))
        .map(|(_, rect)| rect)
        .unwrap_or_else(|| panic!("未绘制：{text}"))
}

/// 在指定行标签右侧找到该行的数值文本，避免与其它行的相同数字混淆。
fn value(output: &FullOutput, row: &str, value: &str) -> Pos2 {
    let anchor = label(output, row).center();
    texts(output)
        .into_iter()
        .filter(|(t, rect)| {
            t.trim() == value
                && (rect.center().y - anchor.y).abs() < 8.
                && rect.center().x > anchor.x
        })
        .map(|(_, rect)| rect.center())
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap_or_else(|| panic!("未找到 {row} 的数值 {value}"))
}

fn click(at: Pos2) -> Vec<Event> {
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    vec![Event::PointerMoved(at), button(true), button(false)]
}

fn enter() -> Event {
    Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }
}

#[test]
fn panorama_presets_keep_the_flat_frame_and_show_per_face_budget() {
    let ctx = crate::panel::ui_context();
    let mut photo = Controls::default();
    photo.settings.resolution = Some([1920, 1080]);
    let mut world = bevy_ecs::world::World::new();
    let camera = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.);
    let mut draw = |events| {
        let out = frame(&ctx, [460., 2200., 1.], events, |ui| {
            photo.show(ui, Some((camera, [960, 540])), &mut world, false);
        });
        (out, photo.panorama, photo.settings.resolution)
    };
    draw(vec![]);
    let (page, _, _) = draw(vec![]);
    draw(click(label(&page, "全景 360").center()));
    let (page, on, size) = draw(vec![]);
    assert!(on);
    assert_eq!(size, Some([8192, 4096]));
    label(&page, "每面采样帧数");
    assert!(!texts(&page).iter().any(|(s, _)| s.contains("全幅分块")));
    draw(click(label(&page, "4K 全景").center()));
    let (page, _, size) = draw(vec![]);
    assert_eq!(size, Some([4096, 2048]));
    draw(click(label(&page, "全景 360").center()));
    let (_, on, size) = draw(vec![]);
    assert!(!on);
    assert_eq!(size, Some([1920, 1080]));
}

#[test]
fn exposure_fields_only_touch_their_own_value() {
    let physical = Exposure {
        mode: ExposureMode::Physical,
        ev100: 3.,
        aperture: 5.6,
        shutter_seconds: 0.02,
        iso: 400.,
        compensation: 0.5,
    };
    let changed = ExposureField::Aperture.write(physical, 8.);
    assert_eq!(changed.aperture, 8.);
    assert_eq!(ExposureField::Aperture.read(changed), 8.);
    assert_eq!(
        (
            changed.mode,
            changed.ev100,
            changed.shutter_seconds,
            changed.iso,
            changed.compensation
        ),
        (ExposureMode::Physical, 3., 0.02, 400., 0.5)
    );
    for (field, value) in [
        (ExposureField::Ev100, 12.5),
        (ExposureField::Aperture, 4.),
        (ExposureField::ShutterSeconds, 0.5),
        (ExposureField::Iso, 800.),
        (ExposureField::Compensation, 1.5),
    ] {
        let next = field.write(physical, value);
        assert_eq!(field.read(next), value);
        assert_eq!(next.mode, ExposureMode::Physical, "字段编辑不能顺带切模式");
    }
    // 模式只是选择用哪组数值，切换时已经调好的光圈、快门和 ISO 不丢失。
    let auto = Exposure {
        mode: ExposureMode::Auto,
        ..physical
    };
    assert_eq!(
        (
            auto.aperture,
            auto.shutter_seconds,
            auto.iso,
            auto.compensation
        ),
        (5.6, 0.02, 400., 0.5)
    );
}

#[test]
fn exposure_controls_commit_each_field_immediately_without_apply() -> Result<()> {
    let ctx = crate::panel::ui_context();
    let mut photo = Controls::default();
    let mut world = bevy_ecs::world::World::new();
    let mut camera = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.);
    let mut draw = |camera: Orbit, events: Vec<Event>| {
        let out = frame(&ctx, [320., 760., 1.25], events, |ui| {
            photo.show(ui, Some((camera, [960, 540])), &mut world, false);
        });
        (out, photo.recall.take())
    };
    draw(camera, vec![]);
    let (out, idle) = draw(camera, vec![]);
    assert!(idle.is_none(), "未改动时不提交曝光，也没有额外的应用步骤");
    assert!(
        texts(&out).iter().all(|(t, _)| !t.contains("应用")),
        "曝光控件必须即时生效，不提供应用按钮"
    );
    // 模式按钮立即提交；其余字段保持当前值（默认手动 EV0 的光圈、快门、ISO、补偿）。
    let (_, edit) = draw(camera, click(label(&out, "自动测光").center()));
    let Some(CameraEdit::Exposure {
        exposure,
        continuing,
    }) = edit
    else {
        anyhow::bail!("点击自动测光应立即提交曝光编辑")
    };
    assert_eq!((exposure.mode, continuing), (ExposureMode::Auto, false));
    assert_eq!(
        exposure,
        Exposure {
            mode: ExposureMode::Auto,
            ..Exposure::default()
        }
    );
    camera = camera.with_exposure(exposure)?;
    // 自动补偿：单击数值输入精确值后回车即提交；正补偿原样保存（正补偿变亮）。
    let (out, _) = draw(camera, vec![]);
    assert!(label(&out, "曝光补偿").right() < 320., "窄窗控件越界");
    let start = value(&out, "曝光补偿", "0");
    draw(camera, click(start));
    assert!(
        draw(camera, vec![Event::Text("1.5".into())]).1.is_none(),
        "输入框还在打字时不应提交半成品"
    );
    let (_, edit) = draw(camera, vec![enter()]);
    let Some(CameraEdit::Exposure {
        exposure,
        continuing,
    }) = edit
    else {
        anyhow::bail!("回车应立即提交曝光补偿")
    };
    assert_eq!(
        (exposure.mode, exposure.compensation, continuing),
        (ExposureMode::Auto, 1.5, false)
    );
    camera = camera.with_exposure(exposure)?;
    let (out, _) = draw(camera, vec![]);
    label(&out, "+1.50 档");
    // 物理模式：光圈、快门、ISO 各自立即提交，保留模式与其它字段。
    let (_, edit) = draw(camera, click(label(&out, "光圈 · 快门 · ISO").center()));
    let Some(CameraEdit::Exposure { exposure, .. }) = edit else {
        anyhow::bail!("应切到物理曝光")
    };
    assert_eq!(
        (exposure.mode, exposure.compensation),
        (ExposureMode::Physical, 1.5),
        "切模式不丢已经调好的补偿"
    );
    camera = camera.with_exposure(exposure)?;
    let (out, _) = draw(camera, vec![]);
    for title in ["光圈 (f/N)", "快门 (秒)", "感光度 (ISO)", "重置曝光"] {
        assert!(label(&out, title).right() < 320., "窄窗控件越界：{title}");
    }
    // 光圈 8 → 4。
    let start = value(&out, "光圈 (f/N)", "8");
    draw(camera, click(start));
    draw(camera, vec![Event::Text("4".into())]);
    let (_, edit) = draw(camera, vec![enter()]);
    let Some(CameraEdit::Exposure { exposure, .. }) = edit else {
        anyhow::bail!("应提交光圈")
    };
    assert_eq!(
        exposure,
        Exposure {
            aperture: 4.,
            ..camera.exposure()
        }
    );
    camera = camera.with_exposure(exposure)?;
    // 快门 0.008 秒 → 0.5 秒。
    let (out, _) = draw(camera, vec![]);
    let start = value(&out, "快门 (秒)", "0.008");
    draw(camera, click(start));
    draw(camera, vec![Event::Text("0.5".into())]);
    let (_, edit) = draw(camera, vec![enter()]);
    let Some(CameraEdit::Exposure { exposure, .. }) = edit else {
        anyhow::bail!("应提交快门")
    };
    assert_eq!(
        exposure,
        Exposure {
            shutter_seconds: 0.5,
            ..camera.exposure()
        }
    );
    camera = camera.with_exposure(exposure)?;
    // ISO 100 → 800；反馈的等效 EV100 与手动公式一致：log2(4² / 0.5 × 100 / 800) = 2。
    let (out, _) = draw(camera, vec![]);
    let start = value(&out, "感光度 (ISO)", "100");
    draw(camera, click(start));
    draw(camera, vec![Event::Text("800".into())]);
    let (_, edit) = draw(camera, vec![enter()]);
    let Some(CameraEdit::Exposure { exposure, .. }) = edit else {
        anyhow::bail!("应提交 ISO")
    };
    assert_eq!(
        exposure,
        Exposure {
            iso: 800.,
            ..camera.exposure()
        }
    );
    camera = camera.with_exposure(exposure)?;
    assert!((camera.exposure().manual_ev100() - 2.).abs() < 1e-4);
    let (out, _) = draw(camera, vec![]);
    label(&out, "等效 EV100 2.00");
    // 手动模式：EV100 数值控件拖动即提交，同一控件连续拖动合并为一条历史。
    let (_, edit) = draw(camera, click(label(&out, "手动 EV").center()));
    let Some(CameraEdit::Exposure { exposure, .. }) = edit else {
        anyhow::bail!("应切到手动 EV")
    };
    camera = camera.with_exposure(exposure)?;
    let (out, _) = draw(camera, vec![]);
    let start = value(&out, "EV100", "0");
    let mut press = click(start);
    press.pop();
    draw(camera, press);
    let end = start + vec2(36., 0.);
    for (x, flag) in [(18., false), (36., true)] {
        let (_, edit) = draw(camera, vec![Event::PointerMoved(start + vec2(x, 0.))]);
        let Some(CameraEdit::Exposure {
            exposure,
            continuing,
        }) = edit
        else {
            anyhow::bail!("拖动 EV100 应立即提交")
        };
        assert_eq!((exposure.mode, continuing), (ExposureMode::Manual, flag));
        assert!(
            exposure.ev100 > 0.,
            "向右拖动应增大 EV100：{}",
            exposure.ev100
        );
        assert_eq!(
            (
                exposure.aperture,
                exposure.shutter_seconds,
                exposure.iso,
                exposure.compensation
            ),
            (4., 0.5, 800., 1.5),
            "拖动 EV100 不得改写其它曝光字段"
        );
    }
    draw(camera, vec![click(end).pop().unwrap()]);
    // 单击精确输入 EV100；反馈与保存值一致，随后重置回到手动 EV0 默认值。
    let (out, _) = draw(camera, vec![]);
    let start = value(&out, "EV100", "0");
    draw(camera, click(start));
    draw(camera, vec![Event::Text("12.5".into())]);
    let (_, edit) = draw(camera, vec![enter()]);
    let Some(CameraEdit::Exposure { exposure, .. }) = edit else {
        anyhow::bail!("应提交 EV100")
    };
    assert_eq!(exposure.ev100, 12.5);
    camera = camera.with_exposure(exposure)?;
    let (out, _) = draw(camera, vec![]);
    label(&out, "当前 EV100 12.50");
    let (_, edit) = draw(camera, click(label(&out, "重置曝光").center()));
    assert!(matches!(
        edit,
        Some(CameraEdit::Exposure { exposure, continuing: false }) if exposure == Exposure::default()
    ));
    Ok(())
}
