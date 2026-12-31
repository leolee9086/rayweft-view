//! 只给 egui 帧注入事件，不依赖桌面焦点、不发送系统键鼠输入。
#[path = "command_page.rs"]
mod command_page;
use super::*;
use anyhow::Result;
use egui::{Context, Event, FullOutput, Pos2, RawInput, Rect, Shape, Ui, vec2};
use rayweft_material_api::{Edit, Entry, Factors, MaterialService, Materials, Recipe, Snapshot};
use rayweft_material_panel::{MaterialPanel, PanelClient};
use std::sync::Arc;

struct Swatches(Arc<Snapshot>);
impl MaterialService for Swatches {
    fn snapshot(&self) -> Option<Arc<Snapshot>> {
        Some(self.0.clone())
    }
    fn submit(&self, _: u64, _: Edit) -> Result<()> {
        panic!("重绘或切换页签不应写入材质历史")
    }
}

fn material() -> (MaterialPanel, PanelClient) {
    let value = Factors {
        color: [0.84, 0.91, 0.95],
        metallic: 0.,
        roughness: 0.03,
    };
    let entries = (1..=25)
        .map(|n| {
            let mut recipe = Recipe::default();
            recipe.settings.rough = value.roughness;
            Entry {
                value,
                original: value,
                recipe,
                changed: false,
                albedo: None,
                name: if n == 17 {
                    "17 · 白色烤漆".into()
                } else {
                    format!("{n} · 亚光金属与拉丝样板 · 加长名称用于检查省略")
                },
            }
        })
        .collect();
    let api = Swatches(Arc::new(Snapshot {
        document: 1,
        enabled: true,
        entries,
        height_note: None,
    }));
    let mut panel = MaterialPanel::default();
    panel.open = true;
    panel.selected = 16;
    (panel, PanelClient(Arc::new(Materials(Arc::new(api)))))
}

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
    crate::ui_frame::run(ctx, raw, |root| tool_panel(root, &mut draw))
}

fn label(output: &FullOutput, text: &str) -> Rect {
    fn locate(s: &Shape, text: &str) -> Option<Rect> {
        match s {
            Shape::Text(t) if t.galley.text().contains(text) => Some(t.visual_bounding_rect()),
            Shape::Vec(group) => group.iter().find_map(|s| locate(s, text)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|s| locate(&s.shape, text).filter(|r| s.clip_rect.contains(r.center())))
        .unwrap_or_else(|| panic!("未绘制：{text}"))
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

#[test]
fn photography_can_cancel_before_a_render_job_or_drawable_view_exists() {
    let ctx = ui_context();
    let mut photo = crate::photography::Controls::default();
    let mut world = bevy_ecs::world::World::new();
    let mut draw = |events| {
        frame(&ctx, [320., 240., 1.25], events, |ui| {
            photo.show(ui, None, &mut world, true);
        })
    };
    draw(vec![]);
    let layout = draw(vec![]);
    label(&layout, "正在准备机位和截面");
    draw(click(label(&layout, "取消出图").center()));
    assert!(photo.cancel && !photo.start && photo.progress.is_none());
}

#[test]
fn photography_clip_checkboxes_freeze_and_recall_the_same_named_frame() -> Result<()> {
    use rayweft_view::{
        camera::{Orbit, Views},
        clipping::ClipVolume,
        transforms::{Transforms, clips::Clip},
    };
    let ctx = ui_context();
    // 工具窗可固定深色或随系统主题；去掉折叠动画，按真实布局点击。
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.style_mut_of(theme, |s| s.animation_time = 0.);
    }
    let mut photo = crate::photography::Controls::default();
    let mut world = bevy_ecs::world::World::new();
    let cam = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.);
    Transforms.attach_camera(&mut world, cam);
    let shape = ClipVolume::new([None; 3], [None, None, Some(-2.)])?;
    let mut make = || {
        Transforms
            .create_clip(
                &mut world,
                "同名框",
                glam::Mat4::IDENTITY,
                Clip {
                    shape,
                    filter: Default::default(),
                    enabled: true,
                },
                |_, _| Ok(()),
            )
            .map(|p| p.0)
    };
    let a = make()?;
    let b = make()?;
    let mut draw = |world: &mut bevy_ecs::world::World, events| -> Result<_> {
        let out = frame(&ctx, [320., 750., 1.25], events, |ui| {
            photo.show(ui, Some((cam, [960, 540])), world, false);
        });
        if let Some(edit) = photo.recall.take() {
            Transforms.edit_camera(world, edit)?;
        }
        Ok(out)
    };
    draw(&mut world, vec![])?;
    let mut press = |name: &str, w: &mut bevy_ecs::world::World| -> Result<()> {
        draw(w, vec![])?; // 首次展开时 egui 先量取内容高度。
        let layout = draw(w, vec![])?;
        draw(w, click(label(&layout, name).center()))?;
        Ok(())
    };
    press("独立裁剪框", &mut world)?;
    press(&format!("同名框 · #{}", a.index()), &mut world)?;
    assert_eq!(
        Views::read(&world).current_clips().ids(),
        Some([b].as_slice())
    );
    press("＋ 记住当前机位", &mut world)?;
    press("不使用", &mut world)?;
    assert_eq!(
        Views::read(&world).current_clips().ids(),
        Some([].as_slice())
    );
    press("机位 1 ·", &mut world)?;
    assert_eq!(
        Views::read(&world).current_clips().ids(),
        Some([b].as_slice())
    );
    press("跟随场景", &mut world)?;
    assert!(Views::read(&world).current_clips().ids().is_none());
    Ok(())
}

#[test]
fn photography_lens_fields_commit_exact_values_and_independent_gestures() -> Result<()> {
    use rayweft_view::{
        camera::{Orbit, Views},
        transforms::CameraEdit,
    };
    let ctx = ui_context();
    let mut photo = crate::photography::Controls::default();
    let mut world = bevy_ecs::world::World::new();
    let cam = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.).with_vertical_fov(38.03819)?;
    let mut draw = |cam, events| {
        let out = frame(&ctx, [320., 570., 1.25], events, |ui| {
            photo.show(ui, Some((cam, [960, 540])), &mut world, false);
        });
        (out, photo.recall.take())
    };
    draw(cam, vec![]);
    let (out, idle) = draw(cam, vec![]);
    assert!(idle.is_none());
    for title in [
        "焦距",
        "垂直视角",
        "近裁平面",
        "重置近裁",
        "重置视角",
        "85 mm",
    ] {
        let rect = label(&out, title);
        assert!(rect.right() < 320., "窄窗控件越界：{title}");
    }
    let enter = || Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    let near = label(&out, "0.00001").center();
    draw(cam, click(near));
    assert!(draw(cam, vec![Event::Text("1.950123".into())]).1.is_none());
    let (_, edit) = draw(cam, vec![enter()]);
    assert!(matches!(
        edit,
        Some(CameraEdit::Lens {
            near_clip: Some(1.950123),
            vertical_fov: None,
            focal_mm: None,
            continuing: false
        })
    ));
    let cam = cam.with_near_clip(1.950123)?;
    let (out, _) = draw(cam, vec![]);
    let start = label(&out, "1.950123").center();
    let mut press = click(start);
    press.pop();
    draw(cam, press);
    let end = start + vec2(36., 0.);
    for (x, continuing) in [(18., false), (36., true)] {
        let (_, edit) = draw(cam, vec![Event::PointerMoved(start + vec2(x, 0.))]);
        assert!(
            matches!(edit, Some(CameraEdit::Lens { near_clip: Some(n), continuing: c, .. }) if c == continuing && n > 1.95)
        );
    }
    draw(cam, vec![click(end).pop().unwrap()]);
    let (out, _) = draw(cam, vec![]);
    let (_, reset) = draw(cam, click(label(&out, "重置近裁").center()));
    assert!(matches!(
        reset,
        Some(CameraEdit::Lens {
            near_clip: Some(Orbit::NEAR),
            vertical_fov: None,
            focal_mm: None,
            continuing: false
        })
    ));
    let (_, preset) = draw(cam, click(label(&out, "35 mm").center()));
    assert!(matches!(
        preset,
        Some(CameraEdit::Lens {
            focal_mm: Some(35.),
            near_clip: None,
            vertical_fov: None,
            continuing: false
        })
    ));
    let (_, remember) = draw(cam, click(label(&out, "＋ 记住当前机位").center()));
    rayweft_view::transforms::Transforms.edit_camera(&mut world, remember.unwrap())?;
    assert!(Views::read(&world).shot(1)?.matches(cam));
    Ok(())
}

#[test]
fn material_uses_window_width_and_keeps_large_controls() {
    let ctx = ui_context();
    let (mut panel, client) = material();
    for size @ [width, height, dpi] in [[410., 660., 1.], [320., 520., 1.25], [670., 860., 1.5]] {
        let mut paint = |events| frame(&ctx, size, events, |ui| panel.show(ui, &client, true));
        paint(vec![]);
        let page = paint(vec![]);
        let v = &ctx.global_style().visuals;
        assert!(v.dark_mode);
        assert_eq!(page.pixels_per_point, dpi);
        let mut card_width = 0.0_f32;
        let mut covered = false;
        for s in &page.shapes {
            if let Shape::Rect(r) = &s.shape {
                if r.fill == v.faint_bg_color {
                    card_width = card_width.max(r.rect.width());
                }
                if r.fill == v.panel_fill && r.rect.contains(egui::pos2(width - 1., height - 1.)) {
                    covered = true;
                }
                if r.fill_texture_id() != egui::TextureId::default() {
                    assert!(
                        r.rect.height() >= 32. && r.rect.right() <= width - 12.,
                        "{:?} at {width}",
                        r.rect
                    );
                }
            }
        }
        assert!(
            covered && (width - 34. ..=width - 22.).contains(&card_width),
            "{card_width} / {width}, covered={covered}"
        );
        assert!(label(&page, "粗糙度").height() >= 14.);
        assert!(label(&page, "粗糙度").left() < 90., "参数名应靠左");
        assert!(label(&page, "共用此材质").right() < width - 12.);
        if height >= 660. {
            // 包括标签上方和下方的渐变条边缘，不只检查文字仍在画面内。
            assert!(page.shapes.iter().all(|s| !matches!(&s.shape,
                Shape::Rect(r) if r.fill_texture_id() != egui::TextureId::default()
                    && r.rect.bottom() > height - 12.
            )));
        }
        for (tab, field) in [
            ("透射与涂层", "折射率"),
            ("UV 映射", "锁定比例"),
            ("高度置换", "启用真实置换"),
            ("表面", "粗糙度"),
        ] {
            let page = paint(vec![]);
            paint(click(label(&page, tab).center()));
            let page = paint(vec![]);
            assert!(label(&page, field).right() <= width - 12.);
            assert!(label(&page, "共用此材质").right() < width - 12.);
        }
        let page = paint(vec![]);
        paint(click(label(&page, "白色烤漆").center()));
        let list = paint(vec![]);
        assert!(label(&list, "搜索名称").left() >= 12.);
        // 选择另一个长名称条目，确认折回编辑页后仍能展开列表。
        paint(click(label(&list, "亚光金属").center()));
        let changed = paint(vec![]);
        assert!(label(&changed, "粗糙度").left() < 90.);
        paint(click(label(&changed, "亚光金属").center()));
        let list = paint(vec![]);
        paint(click(label(&list, "搜索名称").center()));
        paint(vec![Event::Text("白色烤漆".into())]);
        // 搜索框与结果都含请求文本，按带编号的结果定位。
        let list = paint(vec![]);
        paint(click(label(&list, "17 · 白色烤漆").center()));
        let reset = paint(vec![]);
        assert!(label(&reset, "粗糙度").left() < 90.);
    }
}

#[test]
fn band_accepts_drag_and_numeric_input_without_quantizing_idle_values() {
    let ctx = ui_context();
    let mut k = 4321.0_f32;
    let mut draw = |events| {
        let output = frame(&ctx, [410., 360., 1.], events, |ui| {
            ui.add(parameter(
                "色温",
                Slider::new(&mut k, 1000.0..=15000.0)
                    .step_by(10.)
                    .suffix(" K"),
                Ramp::Temperature,
            ));
        });
        (output, k)
    };
    let (start, before) = draw(vec![]);
    assert_eq!(before, 4321.);
    let at = label(&start, "色温").center();
    // Slider 使用 Sense::drag，必须有一帧处于按下状态，不能合并成无停留点击。
    let mut press = click(at);
    press.pop();
    let (_, after) = draw(press);
    assert!(after < 3500., "标签不得吞掉滑动输入：{after}");
    let end = at + vec2(120., 0.);
    let (_, dragged) = draw(vec![Event::PointerMoved(end)]);
    assert!(dragged > 6500. && dragged < 9000., "拖动未生效：{dragged}");
    draw(vec![click(end).pop().unwrap()]);
    let (out, _) = draw(vec![]);
    draw(click(label(&out, " K").center()));
    let (_, edited) = draw(vec![
        Event::Text("6300".into()),
        Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        },
    ]);
    assert_eq!(edited, 6300.);
}

// 使用真实文档资源。场景另有名为“活动相机”的节点，当前相机改名后仍只有其行带徽标。
fn scene() -> Result<(bevy_ecs::world::World, crate::outliner::Outline)> {
    use glam::Vec3;
    use rayweft_view::{
        camera::Orbit,
        hierarchy::Trees,
        transforms::{Transforms, active_camera},
    };
    let mut world = bevy_ecs::world::World::new();
    let root = Transforms.group(&mut world, None, "室外 · 庭院")?;
    Transforms.group(&mut world, Some(root), "lion_head")?;
    Transforms.group(&mut world, Some(root), "活动相机")?;
    Transforms.attach_camera(&mut world, Orbit::fit(Vec3::ZERO, Vec3::ONE, 1.));
    let cam = active_camera(&world).unwrap();
    Transforms.rename(&mut world, cam, "入口人视")?;
    let lamp = Transforms.group(&mut world, None, "草坪灯 (26).IES")?;
    let mut tree = crate::outliner::Outline::default();
    tree.invalidate();
    tree.reveal(Trees.get(&mut world), lamp);
    Ok((world, tree))
}

#[test]
fn tree_lists_document_bookmarks_and_recalls_their_camera_and_clips() -> Result<()> {
    use rayweft_view::camera::ViewEdit;
    use rayweft_view::{
        camera::{ClipSet, Orbit, Views},
        hierarchy::Trees,
        transforms::{CameraEdit, Transforms, active_camera},
    };
    let ctx = ui_context();
    let (mut w, mut tree) = scene()?;
    let camera = active_camera(&w).unwrap();
    let original = Orbit::fit(glam::Vec3::ZERO, glam::Vec3::ONE, 1.);
    let second = original.with_lens(None, Some(50.), Some(0.25))?;
    let count = Trees.get(&mut w).nodes.len();
    ViewEdit::new(&mut w).remember(original, 1.9)?;
    let empty = ClipSet::empty(&w);
    Transforms.edit_camera(&mut w, CameraEdit::Clips(empty.clone()))?;
    ViewEdit::new(&mut w).remember(second, 1.5)?;
    Transforms.edit_camera(&mut w, CameraEdit::Clips(ClipSet::default()))?;
    let id = Views::read(&w).numbered(2)?.id;
    let revision = Trees.revision(&w);
    assert_eq!(Trees.get(&mut w).nodes.len(), count + 2);
    assert_eq!(Transforms.transform_row(&w, id).unwrap().kind, "camera");
    tree.invalidate();
    let draw = |tree: &mut crate::outliner::Outline, w: &mut bevy_ecs::world::World, events| {
        let mut hit = None;
        let out = frame(&ctx, [360., 740., 1.], events, |ui| {
            let id = active_camera(w);
            hit = tree.show(ui, w, id, None);
        });
        (out, hit)
    };
    draw(&mut tree, &mut w, vec![]);
    let (layout, _) = draw(&mut tree, &mut w, vec![]);
    label(&layout, "当前相机");
    label(&layout, "已记相机");
    label(&layout, "机位 1");
    let pos = label(&layout, "机位 2").center();
    let (_, hit) = draw(&mut tree, &mut w, click(pos));
    assert_eq!(hit, Some(id));
    Trees.select(&mut w, id)?;
    Transforms.edit_camera(&mut w, CameraEdit::FromEntity(id))?;
    let mut live = original;
    assert!(Transforms.pull_camera(&mut w, &mut live)?);
    assert!(Views::read(&w).shot(2)?.matches(live));
    assert_eq!(Views::read(&w).current_clips(), &empty);
    assert_eq!(active_camera(&w), Some(camera));
    assert_eq!(Trees.revision(&w), revision);
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    Transforms.pull_camera(&mut w, &mut live)?;
    assert!(Views::read(&w).shot(1)?.matches(live));
    assert_eq!(Views::read(&w).current_clips(), &ClipSet::default());
    ViewEdit::new(&mut w).remove(1)?;
    assert_eq!(Views::read(&w).numbered(1)?.id, id);
    assert_eq!(Trees.get(&mut w).nodes.len(), count + 1);
    tree.invalidate();
    let (next, _) = draw(&mut tree, &mut w, vec![]);
    let (mut other, mut other_tree) = scene()?;
    ViewEdit::new(&mut other).remember(original, 1.9)?;
    ViewEdit::new(&mut other).remember(second, 1.5)?;
    ViewEdit::new(&mut other).remove(1)?;
    other_tree.invalidate();
    let mut press = click(label(&next, "机位 2").center());
    let release = press.pop().unwrap();
    draw(&mut tree, &mut w, press);
    let (changed, hit) = draw(&mut other_tree, &mut other, vec![release]);
    label(&changed, "机位 2");
    assert!(hit.is_none());
    Ok(())
}

#[test]
fn active_camera_marker_tracks_binding_not_name_or_selection() -> Result<()> {
    use rayweft_view::{hierarchy::Trees, transforms::active_camera};
    let ctx = ui_context();
    let (mut w, mut tree) = scene()?;
    let camera = active_camera(&w);
    assert_ne!(camera, tree.selected);
    let lamp = Trees
        .get(&mut w)
        .nodes
        .values()
        .find(|n| n.name.as_ref().starts_with("草坪灯"))
        .unwrap()
        .id;
    let editor = crate::transform_panel::Editor::default();
    let mut draw = |events, camera| {
        let mut clicked = None;
        let out = frame(&ctx, [410., 660., 1.], events, |ui| {
            clicked = tree.show(ui, &mut w, camera, Some(&editor))
        });
        (out, clicked)
    };
    draw(vec![], camera);
    let (out, _) = draw(vec![], camera);
    let tag = label(&out, "当前相机");
    assert!((tag.center().y - label(&out, "入口人视").center().y).abs() < 3.);
    assert!(tag.left() > label(&out, "入口人视").right());
    let left = label(&out, "入口人视").left();
    assert!(left < 70. && (left - label(&out, "室外").left()).abs() < 2.);
    assert!((label(&out, "lion_head").left() - left - 17.).abs() < 2.);
    let (_, hit) = draw(click(label(&out, "定位相机").center()), camera);
    assert_eq!(hit, camera);
    let (_, hit) = draw(click(label(&out, "入口人视").center()), camera);
    assert_eq!(hit, camera);
    let (_, hit) = draw(click(tag.center()), camera);
    assert_eq!(hit, camera);
    let (switched, _) = draw(vec![], Some(lamp));
    assert!((label(&switched, "当前相机").center().y - tag.center().y - 37.).abs() < 2.);
    let (out, _) = draw(vec![], None);
    assert!(
        !out.shapes
            .iter()
            .any(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text()=="当前相机"))
    );
    Ok(())
}

/// 同一套 egui 上下文、主题、提交与读回，不需要桌面焦点或模拟系统输入。
#[test]
#[ignore = "需要可用 GPU；将原生面板验收图写入 target/panel-check"]
fn panel_pixels() -> Result<()> {
    use rayweft_view::{
        device::{self, Workload},
        transforms::active_camera,
    };
    let gpu = device::open(Workload::Raster, None, |_| {})?;
    let dir = std::path::Path::new("target/panel-check");
    std::fs::create_dir_all(dir)?;
    let render = |name: &str, size: [f32; 3], mut body: &mut dyn FnMut(&mut Ui)| -> Result<()> {
        let ctx = ui_context();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let width = (size[0] * size[2]).round() as u32;
        let height = (size[1] * size[2]).round() as u32;
        let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("panel-check"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut renderer = Renderer::new(&gpu.device, format, Default::default());
        let view = tex.create_view(&Default::default());
        // 第一帧上传字形，第二帧包含滚动条所占的实测宽度。
        for _ in 0..2 {
            let out = frame(&ctx, size, vec![], &mut body);
            submit(
                &mut renderer,
                winit::dpi::PhysicalSize::new(width, height),
                &ctx,
                out,
                crate::panel::PaintTarget {
                    device: &gpu.device,
                    queue: &gpu.queue,
                    color: &view,
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                },
            );
        }
        let image = crate::export::readback(
            &gpu.device,
            &gpu.queue,
            gpu.device.create_command_encoder(&Default::default()),
            &tex,
        )?;
        image.save(dir.join(format!("{name}.png")))?;
        let fill = ctx.global_style().visuals.panel_fill.to_array();
        for (x, y) in [
            (0, 0),
            (0, height - 1),
            (width - 1, 0),
            (width - 1, height - 1),
        ] {
            assert_eq!(image.get_pixel(x, y).0, fill, "{name} 的客户区未铺满");
        }
        Ok(())
    };
    let (mut panel, client) = material();
    let (mut world, mut tree) = scene()?;
    let cam = active_camera(&world);
    let editor = crate::transform_panel::Editor::default();
    for (mode, size) in [
        ("default", [410., 660., 1.]),
        ("narrow", [320., 540., 1.25]),
        ("wide", [624., 840., 1.5]),
    ] {
        render(&format!("material-{mode}"), size, &mut |ui| {
            panel.show(ui, &client, true)
        })?;
        render(&format!("tree-{mode}"), size, &mut |ui| {
            tree.show(ui, &mut world, cam, Some(&editor));
        })?;
    }
    Ok(())
}
