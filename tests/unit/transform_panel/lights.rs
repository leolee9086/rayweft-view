use super::super::lamp_markers::KEY;
use super::{Action, Editor, label_center, label_position};
use anyhow::Result;
use bevy_ecs::prelude::{Entity, World};
use egui::{Event, Pos2};
use rayweft_view::{
    light_rig::PhotometricLights,
    transforms::{SceneChange, Transforms, lights::Snapshot, modifiers::Modifiers},
};

fn fixture() -> Result<(World, Entity, Entity)> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("test.ies");
    std::fs::write(
        &file,
        "IESNA:LM-63-2002\nTILT=NONE\n1 1000 1 3 3 1 2 0 0 0\n1 1 10\n0 90 180\n0 90 180\n100 25 0 100 50 0 100 75 0\n",
    )?;
    let mut w = World::new();
    let mut add = |name: &str| {
        PhotometricLights.spawn(
            &mut w,
            PhotometricLights.load(&file)?,
            name.into(),
            glam::Vec3::ZERO,
        )
    };
    let a = add("壁灯")?;
    let b = add("吊灯")?;
    Ok((w, a, b))
}

fn focus(editor: &mut Editor, w: &World, id: Entity) {
    editor.focus_entity(Transforms.transform_row(w, id));
    editor.sync_modifiers(&std::sync::Arc::new(Modifiers::default()), w, Some(id));
}

fn frame(
    ctx: &egui::Context,
    editor: &mut Editor,
    events: Vec<Event>,
    focused: bool,
) -> (egui::FullOutput, bool) {
    let mut redraw = false;
    let out = crate::ui_frame::run(
        ctx,
        egui::RawInput {
            events,
            focused,
            ..Default::default()
        },
        |ui| {
            redraw |= editor.show(ui, |_| panic!("调灯时不应读取选集"));
        },
    );
    (out, redraw)
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    }
}

fn intensity(w: &World, id: Entity) -> f32 {
    Snapshot::read(w, id).unwrap().values.intensity
}

fn commit(editor: &mut Editor, w: &mut World, id: Entity) -> Result<f32> {
    let Some(Action::Operation(op)) = editor.pending.take() else {
        panic!("松手前就应生成调光操作")
    };
    let mut published = Vec::new();
    op.run(&Transforms, w, &mut |w, change| {
        assert!(matches!(change, SceneChange::Light(e) if e == id));
        published.push(intensity(w, id));
        Ok((1, false))
    })?;
    assert_eq!(published, [intensity(w, id)]);
    assert!(editor.sync_modifiers(&std::sync::Arc::new(Modifiers::default()), w, Some(id)));
    Ok(published[0])
}

#[test]
fn ies_web_redraws_without_edit_and_drag_publishes_before_release() -> Result<()> {
    let (mut w, id, other) = fixture()?;
    let mut editor = Editor::default();
    let ctx = egui::Context::default();
    focus(&mut editor, &w, id);
    editor.rotation = [0., 15., 0.];
    let render = |editor: &mut Editor, events| frame(&ctx, editor, events, true);
    render(&mut editor, vec![]);
    let (shown, redraw) = render(&mut editor, vec![]);
    assert!(!redraw && label_position(&shown, |t| t == "应用灯光").is_none());
    let web = label_center(&shown, "显示光域网");
    render(
        &mut editor,
        vec![Event::PointerMoved(web), button(web, true)],
    );
    assert!(render(&mut editor, vec![button(web, false)]).1);
    assert!(editor.pending.is_none() && !editor.marker_view.details(KEY));
    let (shown, redraw) = render(&mut editor, vec![]);
    assert!(!redraw);
    let start = label_position(&shown, |t| t.ends_with('×')).expect("强度倍率输入框");
    render(
        &mut editor,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    let mut value = intensity(&w, id);
    for x in [16., 32., 58.] {
        assert!(
            render(
                &mut editor,
                vec![Event::PointerMoved(start + egui::vec2(x, 0.))]
            )
            .1
        );
        let next = commit(&mut editor, &mut w, id)?;
        assert!(next > value);
        value = next;
    }
    render(
        &mut editor,
        vec![button(start + egui::vec2(58., 0.), false)],
    );
    assert!(editor.pending.is_none());
    assert_eq!(editor.rotation, [0., 15., 0.]);
    assert!(!editor.marker_view.details(KEY));
    for (redo, expected) in [(false, 1.), (true, value)] {
        Transforms.replay_with(&mut w, redo, |w, change| {
            assert!(matches!(change, SceneChange::Light(e) if e == id));
            assert_eq!(intensity(w, id), expected);
            Ok(())
        })?;
    }
    focus(&mut editor, &w, other);
    assert!(editor.marker_view.details(KEY));
    assert!(!render(&mut editor, vec![]).1);
    assert_eq!(intensity(&w, other), 1.);
    Ok(())
}

#[test]
fn typed_intensity_is_live_and_a_failed_edit_does_not_retry() -> Result<()> {
    let (mut w, id, other) = fixture()?;
    let mut editor = Editor::default();
    let ctx = egui::Context::default();
    focus(&mut editor, &w, id);
    let render = |editor: &mut Editor, events| frame(&ctx, editor, events, true);
    render(&mut editor, vec![]);
    let start = label_position(&render(&mut editor, vec![]).0, |t| t.ends_with('×')).unwrap();
    render(
        &mut editor,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    render(&mut editor, vec![button(start, false)]);
    render(&mut editor, vec![]);
    render(&mut editor, vec![Event::Text("0.56".into())]);
    assert_eq!(commit(&mut editor, &mut w, id)?, 0.56);
    render(&mut editor, vec![Event::Text("7".into())]);
    let Some(Action::Operation(op)) = editor.pending.take() else {
        panic!("连续输入没有更新")
    };
    assert!(
        op.run(&Transforms, &mut w, &mut |w, _| {
            assert_eq!(intensity(w, id), 0.567);
            anyhow::bail!("拒绝同步")
        })
        .is_err()
    );
    assert_eq!(intensity(&w, id), 0.56);
    editor.sync_modifiers(&std::sync::Arc::new(Modifiers::default()), &w, Some(id));
    assert!(!frame(&ctx, &mut editor, vec![], false).1);
    assert!(!render(&mut editor, vec![]).1);
    focus(&mut editor, &w, other);
    assert!(!render(&mut editor, vec![Event::Text("8".into())]).1);
    assert!(editor.pending.is_none());
    assert_eq!(intensity(&w, other), 1.);
    Ok(())
}

#[test]
fn lamp_details_are_per_provider_and_reuse_the_profile_under_parent_transforms() -> Result<()> {
    use glam::{Mat4, Quat, Vec3};
    use rayweft_view::{
        gizmos::markers::{MarkerView, Markers},
        light_rig::Distribution,
        scene::Node,
    };
    let (mut w, id, other) = fixture()?;
    let mut view = MarkerView::default();
    let mut batch = Markers::default();
    // 模拟上层旋转、非均匀缩放后已传播的世界矩阵，光轴不应被拉长。
    let pos = Vec3::new(2., 3., 4.);
    let local = w.get::<Node>(id).unwrap().local;
    w.get_mut::<Node>(id).unwrap().global = Mat4::from_scale_rotation_translation(
        Vec3::new(2., 4., 3.),
        Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
        pos,
    ) * local;
    view.focus(Some(id));
    view.set_details("emitter", false);
    super::super::lamp_markers::collect(&w, &view, &mut batch);
    assert_eq!(batch.icons.len(), 2);
    assert!(
        batch
            .icons
            .iter()
            .any(|i| i.entity == other && i.hit_radius > 0.)
    );
    let web = &batch.wires[0];
    assert!(std::sync::Arc::ptr_eq(
        &web.paths,
        &w.get::<Distribution>(id).unwrap().curves
    ));
    assert!(
        web.transform
            .transform_point3(Vec3::NEG_Z)
            .abs_diff_eq(pos + Vec3::X * 0.5, 1e-5)
    );
    view.set_details(KEY, false);
    let mut hidden = Markers::default();
    super::super::lamp_markers::collect(&w, &view, &mut hidden);
    assert!(hidden.wires.is_empty());
    assert_eq!(hidden.icons.len(), 2);
    Ok(())
}
