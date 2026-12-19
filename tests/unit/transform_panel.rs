use super::*;

// 从实际绘制的文本定位操作点。没有渲染出按钮时测试应失败，不能从编辑器内取测试矩形。
fn label_center(frame: &egui::FullOutput, label: &str) -> egui::Pos2 {
    fn locate(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(t.visual_bounding_rect().center())
            }
            egui::Shape::Vec(items) => items.iter().find_map(|s| locate(s, label)),
            _ => None,
        }
    }
    frame
        .shapes
        .iter()
        .find_map(|s| locate(&s.shape, label).filter(|p| s.clip_rect.contains(*p)))
        .unwrap_or_else(|| panic!("未找到可见控件：{label}"))
}

fn frames() -> impl Fn(&mut Editor, Vec<egui::Event>) -> egui::FullOutput {
    let ctx = egui::Context::default();
    move |editor, events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |root| editor.show(root),
        )
    }
}

#[test]
fn sampling_preserves_numeric_draft() -> anyhow::Result<()> {
    use rayweft_view::transforms::{Transforms, modifiers::Modifiers};
    let mut w = bevy_ecs::world::World::new();
    let id = Transforms.group(&mut w, None, "书房")?;
    let mut editor = Editor::default();
    editor.load(Transforms.transform_row(&w, id));
    editor.rotation = [0., 45., 0.];
    editor.scale = [1., 2., 1.];
    w.get_mut::<rayweft_view::scene::Node>(id).unwrap().global =
        glam::Mat4::from_translation(glam::Vec3::Y);
    editor.sync_modifiers(&Modifiers::default(), &w, Some(id));
    assert_eq!(editor.row.unwrap().world_position, [0., 1., 0.]);
    assert_eq!(editor.rotation, [0., 45., 0.]);
    assert_eq!(editor.scale, [1., 2., 1.]);
    Ok(())
}

#[test]
fn empty_selection_redoes_after_forgetting_a_light() {
    use bevy_ecs::world::World;
    let id = World::new().spawn_empty().id();
    let key = id.to_bits().to_string();
    let mut editor = Editor {
        open: true,
        marked: [key.clone(), "other".into()].into(),
        target: Some((key.clone(), "配光灯".into())),
        ..Default::default()
    };
    editor.load(Some(TransformRow {
        parent: None,
        entity: key,
        name: None,
        kind: "light",
        position: [0.; 3],
        world_position: [0.; 3],
        local_matrix: glam::Mat4::IDENTITY.to_cols_array(),
    }));
    editor.forget(id);
    assert!(editor.row.is_none() && editor.target.is_none());
    assert_eq!(editor.marked, ["other".into()].into());
    let frame = frames();
    frame(&mut editor, vec![]);
    let shown = frame(&mut editor, vec![]);
    let pos = label_center(&shown, "重做");
    for pressed in [true, false] {
        frame(
            &mut editor,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert!(matches!(editor.pending, Some(Action::History(true))));
}
#[test]
fn numeric_panel_emits_only_on_apply() {
    let mut editor = Editor {
        open: true,
        ..Default::default()
    };
    editor.set_handles(
        rayweft_view::gizmos::TranslationHandles::specs().map(|p| p.0).into(),
    );
    editor.load(Some(TransformRow {
        parent: None,
        entity: "41".into(),
        name: None,
        kind: "light",
        position: [0.; 3],
        world_position: [0.; 3],
        local_matrix: glam::Mat4::IDENTITY.to_cols_array(),
    }));
    editor.position = [1., 2., 3.];
    let frame = frames();
    frame(&mut editor, vec![]);
    let shown = frame(&mut editor, vec![]);
    assert!(editor.pending.is_none());
    let pos = label_center(&shown, "应用变换");
    for pressed in [true, false] {
        frame(
            &mut editor,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    let Some(Action::Apply(entity, position)) = editor.pending.take() else {
        panic!("未生成位置命令")
    };
    assert_eq!(entity, "41");
    assert_eq!(position.position, Some([1., 2., 3.]));
    let shown = frame(&mut editor, vec![]);
    let start = label_center(&shown, "↔ X");
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    };
    frame(
        &mut editor,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    frame(
        &mut editor,
        vec![egui::Event::PointerMoved(start + egui::vec2(20., 0.))],
    );
    assert!(matches!(
        editor.pending.take(),
        Some(Action::StartDrag(ids, rule, Some(pivot)))
            if ids == ["41"] && rule == "x" && pivot == [0.; 3]
    ));
    let end = start + egui::vec2(50., 0.);
    frame(&mut editor, vec![egui::Event::PointerMoved(end)]);
    assert!(matches!(
        editor.pending.take(),
        Some(Action::Drag([0.5, 0., 0.], None))
    ));
    frame(&mut editor, vec![button(end, false)]);
    assert!(matches!(
        editor.pending.take(),
        Some(Action::Drag([0.5, 0., 0.], Some(true)))
    ));
}

#[path = "transform_panel/scrub.rs"]
mod scrub;
