//! 不打开桌面窗口。走和主视口相同的注册、绘制、命中、鼠标事件和世界事务。
use super::*;
use crate::transform_panel::Marks;
use rayweft_view::{
    hierarchy::Trees,
    scene::{Geometry, Primitive},
    transforms::PivotMode,
};

fn model(upper: Vec3) -> Geometry {
    Geometry(
        vec![Primitive {
            positions: vec![[0.; 3], [upper.x, 0., 0.], upper.into()],
            indices: vec![0, 1, 2],
            normals: vec![],
            uv: vec![],
            image: None,
            color: [1.; 4],
            material: None,
        }]
        .into(),
    )
}

fn knob(editor: &Editor, sides: [i8; 3]) -> Knob {
    *editor
        .gizmo
        .markers
        .boxes
        .grips
        .iter()
        .find(|k| k.grip.sides() == sides)
        .unwrap()
}

fn move_to(e: &mut Editor, eg: &egui::Context, p: Pos2) {
    e.handle_event(
        eg,
        &E::CursorMoved {
            device_id: DeviceId::dummy(),
            position: winit::dpi::PhysicalPosition::new(p.x.into(), p.y.into()),
        },
        true,
        Gesture::None,
    );
}

fn mouse(e: &mut Editor, eg: &egui::Context, down: bool) {
    assert!(e.handle_event(
        eg,
        &E::MouseInput {
            device_id: DeviceId::dummy(),
            state: if down {
                ElementState::Pressed
            } else {
                ElementState::Released
            },
            button: MouseButton::Left,
        },
        true,
        if down {
            Gesture::Start
        } else {
            Gesture::Release
        }
    ));
}

fn preview(e: &mut Editor, w: &mut World, service: &Gizmos, end: Option<bool>) -> Result<[f32; 3]> {
    let Some(Action::Drag(value, finish)) = e.pending.take() else {
        panic!("缺少拖动采样")
    };
    assert_eq!(finish, end);
    service.sample(w, None, Some(value), finish, |_, _| Ok(()))?;
    Ok(value)
}

#[test]
fn model_corner_preview_opposite_history_and_selection_identity() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let context = cordis::Context::new();
    macro_rules! mount {
        ($p:expr) => {
            rt.block_on(context.spawn(cordis::PreparedPlugin::from_input($p, ())))
                .map_err(|e| anyhow::anyhow!("{e}"))?
        };
    }
    let _t = mount!(TransformPlugin);
    let _g = mount!(GizmoPlugin);
    let _m = mount!(TranslationHandles);
    let _a = mount!(AffineHandles);
    let service = context.try_service::<Gizmos>()?;
    let mut w = World::new();
    let base = Mat4::from_scale_rotation_translation(
        Vec3::new(-1.2, 0.8, 1.1),
        glam::Quat::from_rotation_z(0.38),
        Vec3::new(1., -0.5, 0.),
    );
    let parent = w
        .spawn(Node {
            source_index: 0,
            parent: None,
            local: base,
            global: base,
        })
        .id();
    let local = Mat4::from_rotation_translation(
        glam::Quat::from_rotation_y(-0.45),
        Vec3::new(0.2, -0.7, 0.1),
    );
    let start = base * local;
    let upper = Vec3::new(2., 1.5, 0.3);
    let id = w
        .spawn((
            Node {
                source_index: 1,
                parent: Some(parent),
                local,
                global: start,
            },
            model(upper),
        ))
        .id();
    let other = Mat4::from_translation(Vec3::new(1.8, 0., 0.));
    let flat = w
        .spawn((
            Node {
                source_index: 2,
                parent: None,
                local: other,
                global: other,
            },
            model(Vec3::new(1., 1., 0.)),
        ))
        .id();
    let eg = egui::Context::default();
    let mut e = Editor::default();
    e.set_handles(service.handles());
    e.gizmo.markers.boxes.hidden = true;
    let cam = Orbit::fit(-Vec3::splat(4.), Vec3::splat(4.), 1.)
        .look_at(Vec3::new(3., 5., 11.), Vec3::ZERO)?;
    let paint = |e: &mut Editor, w: &mut World, scene| {
        let active = Trees.selected(w);
        e.sync_modifiers(&std::sync::Arc::new(Modifiers::default()), w, active);
        e.sync_markers(&service, w, active);
        e.sync_corners(&Trees, w, scene);
        let _ = crate::ui_frame::run(
            &eg,
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.))),
                ..Default::default()
            },
            |ui| e.overlay(ui.ctx(), Some((cam, [1000; 2]))),
        );
    };
    Trees.select(&mut w, id)?;
    e.focus_entity(Transforms.transform_row(&w, id));
    paint(&mut e, &mut w, 0);
    assert!(e.gizmo.markers.boxes.grips.is_empty());
    e.gizmo.mode = Mode::Scale;
    e.gizmo.filter();
    paint(&mut e, &mut w, 0);
    assert_eq!(e.gizmo.markers.boxes.grips.len(), 8);
    assert!(e.gizmo.markers.boxes.lines.is_empty());
    let frame = e.gizmo.frame.unwrap();
    let center = frame.project(frame.origin).unwrap();
    assert!(e.begin_handle(center));
    assert!(matches!(&e.pending, Some(Action::StartDrag(_,name,_,_)) if name=="scale"));
    e.cancel_drag();
    let k = knob(&e, [1; 3]);
    let fixed = knob(&e, [-1; 3]).anchor;
    assert!(k.anchor.abs_diff_eq(start.transform_point3(upper), 1e-6));
    assert!(fixed.abs_diff_eq(start.transform_point3(Vec3::ZERO), 1e-6));
    let pointer = |factor| {
        let to = frame.project(fixed + (k.anchor - fixed) * factor).unwrap();
        k.center + (to - frame.project(k.anchor).unwrap())
    };
    move_to(&mut e, &eg, k.center);
    mouse(&mut e, &eg, true);
    let Some(Action::StartCorner(begin)) = e.pending.take() else {
        panic!("未拾取角点")
    };
    assert!(begin.validate(&e, &Trees, &w, 1).is_err());
    assert!(begin.validate(&e, &Trees, &World::new(), 0).is_err());
    Trees.select(&mut w, flat)?;
    assert!(begin.validate(&e, &Trees, &w, 0).is_err());
    Trees.select(&mut w, id)?;
    begin.validate(&e, &Trees, &w, 0)?;
    begin.begin(&service, &Trees, &mut w)?;
    move_to(&mut e, &eg, pointer(-0.25));
    paint(&mut e, &mut w, 0);
    let value = preview(&mut e, &mut w, &service, None)?;
    assert!(value[0] > 0. && value[0] < 0.001);
    move_to(&mut e, &eg, pointer(1.6));
    paint(&mut e, &mut w, 1);
    let value = preview(&mut e, &mut w, &service, None)?;
    assert!(Vec3::from(value).abs_diff_eq(Vec3::splat(1.6), 1e-4));
    let scaled = w.get::<Node>(id).unwrap().global;
    assert!(scaled.transform_point3(Vec3::ZERO).abs_diff_eq(fixed, 1e-5));
    assert!(
        scaled
            .transform_point3(upper)
            .abs_diff_eq(fixed + (k.anchor - fixed) * 1.6, 1e-4)
    );
    assert_eq!(w.get::<Node>(parent).unwrap().global, base);
    mouse(&mut e, &eg, false);
    paint(&mut e, &mut w, 2);
    preview(&mut e, &mut w, &service, Some(true))?;
    for (redo, expected) in [(false, start), (true, scaled), (false, start)] {
        Transforms.replay_with(&mut w, redo, |_, _| Ok(()))?;
        assert!(
            w.get::<Node>(id)
                .unwrap()
                .global
                .abs_diff_eq(expected, 1e-5)
        );
    }

    // 包含一对父子和另一块平板。即使启用了跟随中心，对角仍固定，子节点只缩放一次。
    e.change_marks(&mut w, Marks::Extend(vec![parent, id, flat]))?;
    e.pivot_mode = PivotMode::SelectionCenter;
    paint(&mut e, &mut w, 3);
    let fixed = knob(&e, [-1; 3]).anchor;
    let k = knob(&e, [1; 3]);
    assert!((k.anchor.x - 2.8).abs() < 1e-5);
    assert!(e.begin_handle(k.center));
    let Some(Action::StartCorner(begin)) = e.pending.take() else {
        panic!()
    };
    begin.validate(&e, &Trees, &w, 3)?;
    begin.begin(&service, &Trees, &mut w)?;
    let dest = frame.project(fixed.lerp(k.anchor, 0.7)).unwrap();
    move_to(
        &mut e,
        &eg,
        k.center + (dest - frame.project(k.anchor).unwrap()),
    );
    paint(&mut e, &mut w, 3);
    preview(&mut e, &mut w, &service, None)?;
    let delta = Mat4::from_translation(fixed)
        * Mat4::from_scale(Vec3::splat(0.7))
        * Mat4::from_translation(-fixed);
    for (entity, before) in [(id, start), (parent, base), (flat, other)] {
        assert!(
            w.get::<Node>(entity)
                .unwrap()
                .global
                .abs_diff_eq(delta * before, 1e-4)
        );
    }
    assert_eq!(w.get::<Node>(id).unwrap().local, local);
    assert!(e.handle_event(&eg, &E::Focused(false), true, Gesture::None));
    preview(&mut e, &mut w, &service, Some(false))?;
    assert!(w.get::<Node>(id).unwrap().global.abs_diff_eq(start, 1e-5));
    assert_eq!(e.pivot_mode, PivotMode::SelectionCenter);
    e.change_marks(&mut w, Marks::Clear)?;
    Trees.select(&mut w, flat)?;
    e.focus_entity(Transforms.transform_row(&w, flat));
    paint(&mut e, &mut w, 4);
    assert_eq!(e.gizmo.markers.boxes.grips.len(), 4);
    assert!(e.begin_handle(knob(&e, [1, 1, -1]).center));
    e.cancel_drag();
    assert!(e.pending.is_none() && !e.grabbing());
    e.set_handles(
        service
            .handles()
            .iter()
            .filter(|s| s.shape != Handle::Uniform)
            .cloned()
            .collect(),
    );
    paint(&mut e, &mut w, 4);
    assert!(e.gizmo.markers.boxes.grips.is_empty());
    Ok(())
}
