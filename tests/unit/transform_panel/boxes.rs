use super::*;
use crate::{
    input::Gesture,
    transform_panel::{Action, clip_markers::ClipMarkers},
};
use anyhow::Result;
use bevy_ecs::world::World;
use glam::Mat4;
use rayweft_view::{
    clipping::Visibility,
    gizmos::{AffineHandles, GizmoPlugin, Gizmos, TranslationHandles},
    scene::Node,
    transforms::{
        TransformPlugin, Transforms,
        clips::{Clip, clip},
        modifiers::Modifiers,
    },
};
use winit::event::{DeviceId, ElementState, MouseButton, WindowEvent as E};

#[path = "corners.rs"]
mod corners;

fn shape() -> ClipVolume {
    ClipVolume::new([Some(-1.); 3], [Some(1.); 3]).unwrap()
}

#[test]
fn clip_box_real_edges_and_near_plane() -> Result<()> {
    let closed = Bounds::new(shape());
    let mut solid = 0;
    closed.edges(|_, _, dashed| {
        assert!(!dashed);
        solid += 1;
    });
    assert_eq!(solid, 12);
    assert_eq!(closed.grips().count(), 26);
    let open = Bounds::new(ClipVolume::new([None; 3], [None, None, Some(2.)])?);
    let mut guides = 0;
    open.edges(|_, _, dashed| {
        assert!(dashed);
        guides += 1;
    });
    assert_eq!(guides, 4);
    assert_eq!(
        open.grips().map(Grip::sides).collect::<Vec<_>>(),
        [[0, 0, 1]]
    );
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::ZERO, -Vec3::Z)?
        .with_near_clip(0.1)?;
    let f = Frame::new(cam, [800, 600], 1., Vec3::ZERO);
    let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
    let [a, b] = segment(f, area, Vec3::new(0.4, 0., 1.), -Vec3::Z).unwrap();
    assert!((a.x - 800.).abs() < 0.01 && (b.x - 400.).abs() < 0.01);
    assert!(segment(f, area, Vec3::Z, Vec3::X).is_none());
    Ok(())
}

#[test]
fn clip_box_frame_press_drag_release_undo_and_hide() -> Result<()> {
    // 与主窗一致的 Cordis 贡献、实体服务、egui 画笔和 winit 事件；不需要系统鼠标。
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = cordis::Context::new();
    macro_rules! mount {
        ($p:expr) => {
            rt.block_on(ctx.spawn(cordis::PreparedPlugin::from_input($p, ())))
                .map_err(|e| anyhow::anyhow!("{e}"))?
        };
    }
    let _t = mount!(TransformPlugin);
    let _g = mount!(GizmoPlugin);
    let _m = mount!(TranslationHandles);
    let _a = mount!(AffineHandles);
    let _c = mount!(ClipMarkers);
    let service = ctx.try_service::<Gizmos>()?;
    let mut w = World::new();
    let transform = Mat4::from_scale_rotation_translation(
        Vec3::new(-2., 1.5, 1.),
        glam::Quat::from_rotation_y(0.3),
        Vec3::X * 0.6,
    );
    let (id, ()) = Transforms.create_clip(
        &mut w,
        "框",
        transform,
        Clip {
            shape: shape(),
            enabled: true,
            filter: Default::default(),
        },
        |_, _| Ok(()),
    )?;
    let mut editor = Editor::default();
    editor.set_handles(service.handles());
    let eg = egui::Context::default();
    let paint = |e: &mut Editor, w: &World, cam: Option<Orbit>, selected| {
        e.sync_modifiers(&std::sync::Arc::new(Modifiers::default()), w, selected);
        e.sync_markers(&service, w, selected);
        crate::ui_frame::run(
            &eg,
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.))),
                ..Default::default()
            },
            |ui| e.overlay(ui.ctx(), cam.map(|c| (c, [1000; 2]))),
        )
    };
    let camera = Orbit::fit(-Vec3::ONE * 4., Vec3::ONE * 4., 1.)
        .look_at(Vec3::new(3., 5., 11.), Vec3::ZERO)?;
    paint(&mut editor, &w, Some(camera), None);
    let line = editor.gizmo.markers.boxes.lines[0].pixels;
    let pixel = line[0].lerp(line[1], 0.5);
    assert_eq!(
        editor.marker_at(&w, camera, [1000; 2], pixel.into()),
        Some(id)
    );
    assert_eq!(
        editor.marker_at(&w, camera.with_vertical_fov(60.)?, [1000; 2], pixel.into()),
        None
    );
    editor.focus_entity(Transforms.transform_row(&w, id));
    editor.open = false;
    editor.marked.insert("8".into());
    let output = paint(&mut editor, &w, Some(camera), Some(id));
    assert!(output.shapes.len() > 50);
    assert_eq!(editor.gizmo.markers.boxes.grips.len(), 26);
    let projected = editor.gizmo.frame.unwrap();
    let pivot = projected.project(projected.origin).unwrap();
    assert!(editor.begin_handle(pivot));
    assert!(
        matches!(&editor.pending,Some(Action::StartDrag(ids,_,Some(_),_)) if ids==&[id.to_bits().to_string()])
    );
    editor.cancel_drag();
    let find = |e: &Editor, sides| {
        *e.gizmo
            .markers
            .boxes
            .grips
            .iter()
            .find(|k| k.grip.sides() == sides)
            .unwrap()
    };
    for sides in [[1, 0, 0], [1, 1, 0], [1, 1, 1]] {
        let knob = find(&editor, sides);
        let mut drag = editor
            .gizmo
            .markers
            .boxes
            .start(knob.center, w.id())
            .unwrap();
        let delta = Vec3::from_array(sides.map(|s| s as f32 * -0.25));
        let dest = projected
            .project(knob.anchor + transform.transform_vector3(delta))
            .unwrap();
        drag.sample(knob.center + (dest - projected.project(knob.anchor).unwrap()));
        assert!(
            Vec3::from(drag.delta).abs_diff_eq(delta, 1e-4),
            "{sides:?} {:?}",
            drag.delta
        );
    }
    let device_id = DeviceId::dummy();
    let button = |state| E::MouseInput {
        device_id,
        state,
        button: MouseButton::Left,
    };
    let moved = |p: Pos2| E::CursorMoved {
        device_id,
        position: winit::dpi::PhysicalPosition::new(p.x.into(), p.y.into()),
    };
    let knob = find(&editor, [1, 0, 0]);
    editor.handle_event(&eg, &moved(knob.center), true, Gesture::None);
    assert!(editor.handle_event(&eg, &button(ElementState::Pressed), true, Gesture::Start));
    let Some(Action::StartBoundary(start)) = editor.pending.take() else {
        panic!("未捕获边界")
    };
    service.begin_boundary(&mut w, start)?;
    let target = projected
        .project(knob.anchor - transform.transform_vector3(Vec3::X * 0.4))
        .unwrap();
    editor.handle_event(
        &eg,
        &moved(knob.center + (target - projected.project(knob.anchor).unwrap())),
        true,
        Gesture::None,
    );
    paint(&mut editor, &w, Some(camera), Some(id));
    let Some(Action::Drag(value, None)) = editor.pending.take() else {
        panic!("没有预览")
    };
    service.sample(&mut w, None, Some(value), None, |_, ids| {
        assert_eq!(ids, &[id]);
        Ok(())
    })?;
    assert!((clip(&w, id).unwrap().shape.bounds().1[0].unwrap() - 0.6).abs() < 1e-4);
    assert!(editor.handle_event(&eg, &button(ElementState::Released), true, Gesture::Release));
    paint(&mut editor, &w, Some(camera), Some(id));
    let Some(Action::Drag(value, Some(true))) = editor.pending.take() else {
        panic!("没有提交")
    };
    service.sample(&mut w, None, Some(value), Some(true), |_, _| Ok(()))?;
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert_eq!(clip(&w, id).unwrap().shape, shape());
    assert_eq!(w.get::<Node>(id).unwrap().global, transform);
    let inside = camera.look_at(transform.w_axis.truncate(), -Vec3::Z)?;
    paint(&mut editor, &w, Some(inside), Some(id));
    assert!(editor.gizmo.frame.unwrap().center.x > 700.);
    // 右下总览中改变右侧面。相机和固定的左侧在整个手势中都不应跟着重定位。
    let before = editor.gizmo.frame.unwrap();
    let fixed = find(&editor, [-1, 0, 0]).anchor;
    let knob = find(&editor, [1, 0, 0]);
    assert!(editor.begin_handle(knob.center));
    let Some(Action::StartBoundary(start)) = editor.pending.take() else {
        panic!("总览没有捕获抓手")
    };
    service.begin_boundary(&mut w, start)?;
    service.sample(&mut w, None, Some([-0.6, 0., 0.]), None, |_, _| Ok(()))?;
    paint(&mut editor, &w, Some(inside), Some(id));
    let during = editor.gizmo.markers.boxes.frame().unwrap();
    assert!(before.cam == during.cam);
    assert_eq!(
        before.project(fixed),
        during.project(find(&editor, [-1, 0, 0]).anchor)
    );
    assert!(editor.handle_event(&eg, &E::Focused(false), true, Gesture::None));
    assert!(matches!(
        editor.pending.take(),
        Some(Action::Drag(_, Some(false)))
    ));
    service.sample(&mut w, None, None, Some(false), |_, _| Ok(()))?;
    assert_eq!(clip(&w, id).unwrap().shape, shape());
    paint(&mut editor, &w, Some(inside), Some(id));
    let knob = find(&editor, [1, 0, 0]);
    assert!(editor.begin_handle(knob.center));
    assert!(editor.handle_event(&eg, &E::Focused(false), true, Gesture::None));
    assert!(editor.pending.is_none() && !editor.grabbing());
    paint(&mut editor, &w, None, Some(id));
    assert!(editor.gizmo.frame.is_none() && editor.gizmo.markers.boxes.lines.is_empty());
    let pre = w.resource::<Visibility>().clone();
    editor.gizmo.markers.boxes.hidden = true;
    paint(&mut editor, &w, Some(camera), Some(id));
    assert!(editor.gizmo.frame.is_none() && editor.gizmo.markers.boxes.grips.is_empty());
    assert!(&pre == w.resource::<Visibility>());
    editor.gizmo.markers.boxes.hidden = false;
    let mut disabled = clip(&w, id).unwrap().clone();
    disabled.enabled = false;
    Transforms.configure_clip(&mut w, id, disabled, |_, _| Ok(()))?;
    paint(&mut editor, &w, Some(camera), Some(id));
    assert_eq!(editor.gizmo.markers.boxes.grips.len(), 26);
    assert_eq!(editor.gizmo.markers.batch.boxes[0].rgb, [159, 166, 179]);
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    paint(&mut editor, &w, Some(camera), None);
    assert!(editor.gizmo.markers.batch.boxes.is_empty());
    Ok(())
}
