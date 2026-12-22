use super::*;

// 从实际绘制的文本定位操作点。没有渲染出按钮时测试应失败，不能从编辑器内取测试矩形。
pub(super) fn label_center(frame: &egui::FullOutput, label: &str) -> egui::Pos2 {
    label_position(frame, |text| text == label).unwrap_or_else(|| panic!("未找到可见控件：{label}"))
}

fn label_position(frame: &egui::FullOutput, matches: impl Fn(&str) -> bool) -> Option<egui::Pos2> {
    fn locate(shape: &egui::Shape, matches: &dyn Fn(&str) -> bool) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(t) if matches(t.galley.text()) => {
                Some(t.visual_bounding_rect().center())
            }
            egui::Shape::Vec(items) => items.iter().find_map(|s| locate(s, matches)),
            _ => None,
        }
    }
    frame
        .shapes
        .iter()
        .find_map(|s| locate(&s.shape, &matches).filter(|p| s.clip_rect.contains(*p)))
}

fn frames() -> impl Fn(&mut Editor, Vec<egui::Event>) -> egui::FullOutput {
    let ctx = egui::Context::default();
    move |editor, events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |root| {
                editor.show(root, |_| panic!("未点击取中心时不应读取选集"));
            },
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
fn outlines_follow_the_effective_drag_set_instead_of_the_focused_row() {
    let mut world = bevy_ecs::world::World::new();
    let [a, b, c] = std::array::from_fn(|_| world.spawn_empty().id());
    let mut editor = Editor::default();
    assert!(editor.outline_roots(None).next().is_none());
    assert_eq!(editor.outline_roots(Some(a)).collect::<Vec<_>>(), [a]);
    editor
        .marked
        .extend([b, c].map(|id| id.to_bits().to_string()));
    let ids = editor
        .outline_roots(Some(a))
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(ids, [b, c].into());
}

#[test]
fn selection_center_only_tracks_navigation_for_a_marked_camera() -> anyhow::Result<()> {
    use rayweft_view::{camera::Orbit, transforms::Transforms};
    let mut w = bevy_ecs::world::World::new();
    let mut cam = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.);
    Transforms.attach_camera(&mut w, cam);
    let id = Transforms.group(&mut w, None, "不随导航移动")?;
    let mut editor = Editor::default();
    editor.focus_entity(Transforms.transform_row(&w, id));
    editor.marked.insert(id.to_bits().to_string());
    editor.set_center(Ok([0.; 3]), PivotMode::SelectionCenter);
    cam.pan(6., 0., 240.);
    assert!(Transforms.navigation(&mut w, cam)?);
    assert!(!editor.refresh_center(&Transforms, &w));

    let camera = Transforms
        .transform_page(&mut w, 0)
        .into_iter()
        .find(|r| r.kind == "camera")
        .unwrap();
    editor.focus_entity(Some(camera));
    let ctx = egui::Context::default();
    let mut draw = |events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                editor.world_controls(ui, |marked| Transforms.selection_center_handles(&w, marked));
            },
        )
    };
    let _ = draw(vec![]);
    let p = label_center(&draw(vec![]), "加入 / 移出当前项");
    let button = |pressed| egui::Event::PointerButton {
        pos: p,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    };
    let _ = draw(vec![egui::Event::PointerMoved(p), button(true)]);
    let _ = draw(vec![button(false)]);
    assert_eq!(editor.marked.len(), 2);
    assert!(!editor.refresh_center(&Transforms, &w));
    cam.pan(12., 0., 240.);
    assert!(Transforms.navigation(&mut w, cam)?);
    assert!(editor.refresh_center(&Transforms, &w));
    assert_eq!(
        editor.pivot,
        Transforms.selection_center_handles(&w, &editor.marked)?
    );
    assert!(!editor.refresh_center(&Transforms, &w));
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
        rayweft_view::gizmos::TranslationHandles::specs()
            .map(|p| p.0)
            .into(),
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
        Some(Action::StartDrag(ids, rule, Some(pivot), PivotMode::Fixed))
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

#[test]
fn light_controls_apply_immediately_and_keep_other_fields() -> anyhow::Result<()> {
    use bevy_ecs::world::World;
    use rayweft_view::transforms::{
        SceneChange, Transforms,
        lights::{Lamp, Snapshot},
        modifiers::Modifiers,
    };
    use threert_render::desc::Light;
    let mut w = World::new();
    let id = Transforms.group(&mut w, None, "窗边补光")?;
    let src = Light::Point {
        color: [0.8, 0.5, 0.2],
        intensity: 100.,
        cast_shadow: true,
        radius: 0.,
        range: 0.,
        volumetric_scattering: 0.3,
        specular_scale: 0.8,
    };
    w.entity_mut(id).insert(Lamp::new(&src));
    let mut editor = Editor::default();
    let mut row = Transforms.transform_row(&w, id).unwrap();
    row.kind = "light";
    editor.focus_entity(Some(row));
    let sync =
        |editor: &mut Editor, w: &World| editor.sync_modifiers(&Modifiers::default(), w, Some(id));
    sync(&mut editor, &w);
    let frame = frames();
    let click = |editor: &mut Editor, label| {
        frame(editor, vec![]);
        let pos = label_center(&frame(editor, vec![]), label);
        for pressed in [true, false] {
            frame(
                editor,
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
        assert!(
            matches!(editor.pending, Some(Action::Operation(_))),
            "{label} 未响应"
        );
    };
    let commit = |editor: &mut Editor, w: &mut World| -> anyhow::Result<_> {
        let Some(Action::Operation(op)) = editor.pending.take() else {
            panic!("按钮应当发起实体操作")
        };
        let mut published = 0;
        op.run(&Transforms, w, &mut |_, change| {
            assert!(matches!(change, SceneChange::Light(e) if e == id));
            published += 1;
            Ok((1, false))
        })?;
        assert_eq!(published, 1);
        sync(editor, w);
        Ok(Snapshot::read(w, id).unwrap().values)
    };
    click(&mut editor, "+1 档");
    let brighter = commit(&mut editor, &mut w)?;
    assert_eq!(brighter.intensity, 200.);
    assert_eq!(brighter.color, [0.8, 0.5, 0.2]);
    click(&mut editor, "暖白 2700 K");
    let warm = commit(&mut editor, &mut w)?;
    assert_eq!((warm.intensity, warm.kelvin), (200., Some(2700.)));
    click(&mut editor, "−1 档");
    let dimmed = commit(&mut editor, &mut w)?;
    assert_eq!((dimmed.intensity, dimmed.kelvin), (100., Some(2700.)));
    click(&mut editor, "颜色");
    let rgb = commit(&mut editor, &mut w)?;
    assert_eq!((rgb.color, rgb.kelvin), ([0.8, 0.5, 0.2], None));
    click(&mut editor, "开灯");
    assert!(!commit(&mut editor, &mut w)?.enabled);
    click(&mut editor, "投射阴影");
    let off = commit(&mut editor, &mut w)?;
    assert!(!off.enabled && !off.cast_shadow);
    click(&mut editor, "还原初始");
    let original = commit(&mut editor, &mut w)?;
    assert_eq!(original, Snapshot::read(&w, id).unwrap().initial);
    // 脚本可指定非 10 K 整数倍，观察面板不能偷偷改写数据。
    use rayweft_view::transforms::lights::{Edit, Patch};
    Transforms.edit_light(
        &mut w,
        id,
        Edit::Set(Patch {
            kelvin: Some(4321.),
            ..Default::default()
        }),
        |_, _| Ok((1, false)),
    )?;
    assert!(sync(&mut editor, &w));
    for _ in 0..3 {
        frame(&mut editor, vec![]);
        assert!(editor.pending.is_none());
        assert!(!sync(&mut editor, &w));
    }
    Ok(())
}

#[path = "transform_panel/lights.rs"]
mod light_input;

#[path = "transform_panel/scrub.rs"]
mod scrub;
