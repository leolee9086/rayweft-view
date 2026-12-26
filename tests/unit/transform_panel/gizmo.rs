use super::*;
use winit::event::{ElementState, MouseButton};
const AX: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];

fn frame() -> Frame {
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::splat(3.), Vec3::ZERO)
        .unwrap();
    Frame {
        cam,
        center: egui::pos2(500., 500.),
        f: 500. / (cam.vertical_fov().to_radians() * 0.5).tan(),
        origin: Vec3::ZERO,
    }
}
#[test]
fn ring_and_scale_follow_projected_geometry() {
    let f = frame();
    let r = f.cam.distance() * 92. / f.f;
    for (i, n) in AX.into_iter().enumerate() {
        let a = AX[(i + 1) % 3] * r;
        let b = n.cross(a);
        let ring = HandleSpec::new("r", Handle::Ring(n.into()), [255; 3], 92.);
        let p = f.project(a).unwrap();
        let q = f.project(b).unwrap();
        assert_eq!(
            f.layout(std::slice::from_ref(&ring), None, Some(p), None),
            Some(0)
        );
        let start = f.point(ring.shape, p).unwrap();
        assert!(
            f.sample(&ring, start, q)
                .unwrap()
                .abs_diff_eq(n * 90., 0.002)
        );
        let bar = HandleSpec::new("s", Handle::Scale(n.into()), [255; 3], 92.);
        let p = f.project(n * r).unwrap();
        assert_eq!(
            f.layout(std::slice::from_ref(&bar), None, Some(p), None),
            Some(0)
        );
        let start = f.point(bar.shape, p).unwrap();
        assert!(
            f.sample(&bar, start, f.project(n * r * 2.).unwrap())
                .unwrap()
                .abs_diff_eq(Vec3::ONE + n, 0.002)
        );
    }
}
#[test]
fn perspective_hit_and_constraint() {
    let f = frame();
    let specs = rayweft_view::gizmos::TranslationHandles::specs().map(|p| p.0);
    let length = f.cam.distance() * 92. / f.f;
    for i in 0..3 {
        let a = AX[i];
        let b = AX[(i + 1) % 3];
        let c = AX[(i + 2) % 3];
        for (h, pos, delta) in [
            (Handle::Arrow(a.into()), a * 0.78, a * 0.4),
            (
                Handle::Plane {
                    u: b.into(),
                    v: c.into(),
                },
                (b + c) * 0.35,
                b * 0.13 - c * 0.07,
            ),
        ] {
            let p = f.project(pos * length).unwrap();
            let q = f.project(pos * length + delta).unwrap();
            assert_eq!(
                f.layout(&specs, None, Some(p), None)
                    .map(|i| specs[i].shape),
                Some(h)
            );
            let d = f.point(h, q).unwrap() - f.point(h, p).unwrap();
            assert!(d.abs_diff_eq(delta, 1e-4), "{h:?} {d:?}");
        }
    }
    assert_eq!(f.layout(&specs, None, Some(f.center), None), Some(6));
    assert_eq!(f.layout(&specs, None, Some(Pos2::ZERO), None), None);
    let mut back = f;
    back.origin = 2. * f.cam.eye();
    assert!(back.layout(&specs, None, Some(f.center), None).is_none());
    let diag = Vec3::new(1., -1., 0.).normalize();
    let extra = [HandleSpec::new(
        "diag",
        Handle::Arrow(diag.into()),
        [180, 90, 20],
        110.,
    )];
    let p = f.project(diag * length).unwrap();
    assert_eq!(f.layout(&extra, None, Some(p), None), Some(0));
    assert_eq!(f.layout(&[], None, Some(p), None), None);
}
#[test]
fn selection_center_refreshes_the_viewport_and_feeds_all_inputs() -> anyhow::Result<()> {
    use super::super::tests::label_center;
    use egui::Event;
    use rayweft_view::{scene::Node, transforms::Transforms};
    use std::cell::Cell;

    let mut w = bevy_ecs::world::World::new();
    let [a, b] = [-1., 1.].map(|x| {
        let m = glam::Mat4::from_translation(Vec3::X * x);
        w.spawn(Node {
            parent: None,
            local: m,
            global: m,
            source_index: 0,
        })
        .id()
    });
    let mut e = Editor::default();
    e.focus_entity(Transforms.transform_row(&w, a));
    let world = std::cell::RefCell::new(w);
    e.set_handles(Arc::from([
        HandleSpec::new("free", Handle::Center, [255; 3], 8.),
        HandleSpec::new("rotate_z", Handle::Ring(Vec3::Z.into()), [255; 3], 92.),
    ]));
    let panel = egui::Context::default();
    let viewport = egui::Context::default();
    let f = frame();
    let paint = |e: &mut Editor| {
        let _ = crate::ui_frame::run(&viewport, Default::default(), |ui| {
            e.overlay(ui.ctx(), Some((f.cam, [1000, 1000])));
        });
    };
    let reads = Cell::new(0);
    let time = Cell::new(0.);
    let fail = Cell::new(false);
    let draw = |e: &mut Editor, events| {
        // 让展开动画在下一帧完成，不依赖机器速度。
        time.set(time.get() + 0.3);
        let mut redraw = false;
        let out = crate::ui_frame::run(
            &panel,
            egui::RawInput {
                events,
                time: Some(time.get()),
                ..Default::default()
            },
            |ui| {
                redraw |= e.show(ui, |marked| {
                    reads.set(reads.get() + 1);
                    anyhow::ensure!(!fail.get(), "等待场景就绪");
                    Transforms.selection_center_handles(&world.borrow(), marked)
                });
            },
        );
        // 与属性宿主一样，在绘制结束时提交给文档，不能让按钮留下私有选择。
        if let Some(request) = e.mark_request.take() {
            e.change_marks(&mut world.borrow_mut(), request).unwrap();
            e.refresh_center(&Transforms, &world.borrow());
        }
        (out, redraw)
    };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    };
    let click = |e: &mut Editor, label: &str| {
        let pos = label_center(&draw(e, vec![]).0, label);
        draw(e, vec![Event::PointerMoved(pos), button(pos, true)]);
        draw(e, vec![button(pos, false)]).1
    };
    draw(&mut e, vec![]);
    click(&mut e, "世界多选 · 0 项");
    draw(&mut e, vec![]);
    assert!(click(&mut e, "加入 / 移出当前项"));
    e.focus_entity(Transforms.transform_row(&world.borrow(), b));
    // 数量变化不应把刚展开的控件折叠，也不能自动覆盖上次指定的枢轴。
    assert!(click(&mut e, "加入 / 移出当前项"));
    assert_eq!(e.pivot, [-1., 0., 0.]);
    assert_eq!(reads.get(), 0);
    fail.set(true);
    click(&mut e, "以选集中心为枢轴");
    assert!(e.center_error.is_some() && e.pending.is_none());
    assert_eq!(e.pivot, [-1., 0., 0.]);
    fail.set(false);
    paint(&mut e);
    assert_eq!(e.gizmo.frame.unwrap().origin, -Vec3::X);
    assert!(click(&mut e, "以选集中心为枢轴"));
    assert!(e.center_error.is_none() && e.pending.is_none() && e.gizmo.frame.is_none());
    assert_eq!(e.pivot, [0.; 3]);
    assert!(!draw(&mut e, vec![]).1);
    paint(&mut e);
    assert!(e.begin_handle(f.center));
    assert!(
        matches!(e.pending.take(), Some(Action::StartDrag(ids, _, Some(p), super::super::PivotMode::Fixed))
        if ids.len() == 2 && p == [0.; 3])
    );
    e.abort_input();

    paint(&mut e);
    assert!(click(&mut e, "旋转"));
    assert!(e.gizmo.frame.is_none());
    let pos = label_center(&draw(&mut e, vec![]).0, "Z °");
    draw(&mut e, vec![Event::PointerMoved(pos), button(pos, true)]);
    let end = pos + Vec2::new(40., 0.);
    draw(&mut e, vec![Event::PointerMoved(end)]);
    assert!(
        matches!(e.pending.take(), Some(Action::StartDrag(ids, name, Some(p), super::super::PivotMode::Fixed))
        if ids.len() == 2 && name == "rotate_z" && p == [0.; 3])
    );
    draw(&mut e, vec![button(end, false)]);
    assert!(matches!(
        e.pending.take(),
        Some(Action::Drag(_, Some(true)))
    ));
    e.turn[2] = 90.;
    assert!(click(&mut e, "应用世界增量"));
    assert!(
        matches!(e.pending.take(), Some(Action::World(ids, edit, super::super::PivotMode::Fixed))
        if ids.len() == 2 && edit.pivot == Some([0.; 3]) && edit.rotate_deg == Some([0., 0., 90.]))
    );
    assert_eq!(reads.get(), 2);
    assert!(click(&mut e, "跟随选集中心"));
    assert_eq!(reads.get(), 3);
    assert!(!draw(&mut e, vec![]).1);
    assert_eq!(reads.get(), 3);
    // 主项移出后，仍被勾选的 B 成为当前项；通过树重新加入 A。
    assert!(click(&mut e, "加入 / 移出当前项"));
    assert!(e.showing_entity(Some(b)));
    assert_eq!(e.pivot, [1., 0., 0.]);
    e.change_marks(
        &mut world.borrow_mut(),
        rayweft_view::hierarchy::Marks::Toggle(a),
    )?;
    assert!(e.refresh_center(&Transforms, &world.borrow()));
    assert_eq!(e.pivot, [0.; 3]);
    assert_eq!(reads.get(), 3);
    assert!(click(&mut e, "应用世界增量"));
    assert!(
        matches!(e.pending.take(), Some(Action::World(_, edit, super::super::PivotMode::SelectionCenter))
        if edit.pivot.is_none())
    );
    // 新手势不能把显示坐标作为显式 pivot 发回执行器。
    assert!(click(&mut e, "移动"));
    paint(&mut e);
    assert!(e.begin_handle(f.center));
    assert!(matches!(
        e.pending.take(),
        Some(Action::StartDrag(
            _,
            _,
            None,
            super::super::PivotMode::SelectionCenter
        ))
    ));
    e.abort_input();
    assert!(click(&mut e, "跟随选集中心"));
    assert_eq!(e.pivot, [0.; 3]);
    assert_eq!(reads.get(), 3);
    assert!(click(&mut e, "跟随选集中心"));
    e.change_marks(
        &mut world.borrow_mut(),
        rayweft_view::hierarchy::Marks::Toggle(a),
    )?;
    assert!(e.refresh_center(&Transforms, &world.borrow()));
    assert_eq!(e.pivot, [1., 0., 0.]);
    paint(&mut e);
    assert_eq!(e.gizmo.frame.unwrap().origin, Vec3::X);
    assert!(!e.refresh_center(&Transforms, &world.borrow()));
    assert!(click(&mut e, "清空选择"));
    assert!(e.row.is_none() && e.marked.is_empty());
    assert!(
        rayweft_view::hierarchy::Trees
            .selected(&world.borrow())
            .is_none()
    );
    Ok(())
}

#[test]
fn viewport_gesture() {
    let f = frame();
    let mut e = Editor {
        open: true,
        ..Default::default()
    };
    e.set_handles(
        rayweft_view::gizmos::TranslationHandles::specs()
            .map(|p| p.0)
            .into(),
    );
    e.load(Some(super::super::TransformRow {
        entity: "5".into(),
        kind: "mesh",
        name: None,
        parent: None,
        local_matrix: glam::Mat4::IDENTITY.to_cols_array(),
        position: [0.; 3],
        world_position: [0.; 3],
    }));
    let ctx = egui::Context::default();
    let paint = |e: &mut Editor| {
        let _ = crate::ui_frame::run(
            &ctx,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.))),
                ..Default::default()
            },
            |ui| e.overlay(ui.ctx(), Some((f.cam, [1000, 1000]))),
        );
    };
    paint(&mut e);
    let device_id = winit::event::DeviceId::dummy();
    let button = |state| E::MouseInput {
        device_id,
        state,
        button: MouseButton::Left,
    };
    let cursor = |p: Pos2| E::CursorMoved {
        device_id,
        position: winit::dpi::PhysicalPosition::new(p.x as f64, p.y as f64),
    };
    assert!(!e.handle_event(&ctx, &cursor(Pos2::ZERO), true, Gesture::None));
    assert!(!e.handle_event(&ctx, &button(ElementState::Pressed), true, Gesture::Start));
    e.handle_event(&ctx, &cursor(f.center), true, Gesture::None);
    assert!(e.handle_event(&ctx, &button(ElementState::Pressed), true, Gesture::Start));
    assert!(matches!(e.pending.take(), Some(Action::StartDrag(..))));
    let delta = f.cam.rotation() * Vec3::X * 0.3;
    assert!(e.handle_event(
        &ctx,
        &cursor(f.project(delta).unwrap()),
        true,
        Gesture::None
    ));
    paint(&mut e);
    assert!(
        matches!(e.pending.take(),Some(Action::Drag(d,None)) if Vec3::from(d).abs_diff_eq(delta,1e-4))
    );
    assert!(e.handle_event(&ctx, &E::Focused(false), true, Gesture::None));
    assert!(matches!(
        e.pending.take(),
        Some(Action::Drag(_, Some(false)))
    ));
    paint(&mut e);
    e.handle_event(&ctx, &cursor(f.center), true, Gesture::None);
    assert!(e.handle_event(&ctx, &button(ElementState::Pressed), true, Gesture::Start));
    e.pending.take();
    assert!(e.handle_event(
        &ctx,
        &button(ElementState::Released),
        true,
        Gesture::Release
    ));
    paint(&mut e);
    assert!(matches!(
        e.pending.take(),
        Some(Action::Drag(_, Some(true)))
    ));
    assert!(e.gizmo.grab.is_none());
}
