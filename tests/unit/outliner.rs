use super::*;
use bevy_ecs::world::World;
use glam::Mat4;
use rayweft_view::{hierarchy::Trees, scene::Node};
#[path = "outliner_edit.rs"]
mod edit_tests;
#[path = "outliner_eyes.rs"]
mod eyes_tests;
#[test]
fn chinese_input_and_rename_history() -> anyhow::Result<()> {
    use egui::{Event::Ime, ImeEvent};
    use rayweft_view::transforms::Transforms;
    let mut w = World::new();
    let id = Transforms.group(&mut w, None, "书房")?;
    let mut o = Outline {
        selected: Some(id),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let frame = |o: &mut Outline, w: &mut World, events| {
        let _ = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                Trees.get(w);
                o.toolbar(ui, w, None);
            },
        );
    };
    frame(&mut o, &mut w, vec![]);
    assert_eq!(o.name, "书房");
    ctx.memory_mut(|m| m.request_focus(egui::Id::new(("tree-name", Some(id)))));
    o.name.clear();
    frame(
        &mut o,
        &mut w,
        vec![Ime(ImeEvent::Preedit {
            text: "diao deng".into(),
            active_range_chars: None,
        })],
    );
    assert!(o.action.is_none());
    frame(&mut o, &mut w, vec![Ime(ImeEvent::Commit("吊灯".into()))]);
    assert_eq!(o.name, "吊灯");
    Transforms.rename(&mut w, id, &o.name)?;
    frame(&mut o, &mut w, vec![]);
    for (redo, expected) in [(false, "书房"), (true, "吊灯")] {
        Transforms.replay_with(&mut w, redo, |_, _| Ok(()))?;
        frame(&mut o, &mut w, vec![]);
        assert_eq!(o.name, expected);
    }
    Transforms.rename(&mut w, id, "一楼 · 灯具")?;
    frame(&mut o, &mut w, vec![]);
    assert_eq!(o.name, "一楼 · 灯具");
    o.name = "保留草稿".into();
    Transforms.rename(&mut w, id, "卧室")?;
    frame(&mut o, &mut w, vec![]);
    assert_eq!(o.name, "保留草稿");
    Ok(())
}

use egui::Pos2;
fn text_center(frame: &egui::FullOutput, expected: &str) -> Pos2 {
    fn find(shape: &egui::Shape, expected: &str) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == expected => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(items) => items.iter().find_map(|item| find(item, expected)),
            _ => None,
        }
    }
    frame
        .shapes
        .iter()
        // 改名框在列表上方，也会绘制当前实体名。目标是下面的可见行，
        // 不能在 Ctrl 移出主项时把键鼠事件送进文本框。
        .filter_map(|shape| find(&shape.shape, expected).filter(|p| shape.clip_rect.contains(*p)))
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap_or_else(|| panic!("未找到按钮：{expected}"))
}

#[cfg(windows)]
#[test]
fn selection_save_follows_members_and_never_falls_back_to_whole_scene() -> anyhow::Result<()> {
    use egui::{Event, PointerButton};
    use rayweft_view::transforms::Transforms;
    let mut w = World::new();
    let current = Transforms.group(&mut w, None, "属性目标")?;
    let marked = Transforms.group(&mut w, None, "模型组合")?;
    let mut editor = Editor::default();
    assert!(Trees.export_roots(&w).is_err());
    Trees.select(&mut w, current)?;
    editor.sync_selection(&w);
    assert_eq!(Trees.export_roots(&w)?, [current]);
    for i in 0..2 {
        if i == 1 {
            editor.change_marks(&mut w, Marks::Toggle(marked))?;
        }
        let label = "另存选中…";
        let expected = if i == 0 {
            vec![current]
        } else {
            vec![current, marked]
        };
        let mut outline = Outline {
            selected: Some(current),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut draw = |events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(390., 720.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    outline.show(ui, &mut w, None, Some(&editor));
                },
            )
        };
        {
            let _ = draw(vec![]);
            let frame = draw(vec![]);
            let pos = text_center(&frame, label);
            for pressed in [true, false] {
                let _ = draw(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
        }
        assert!(outline.save_selection);
        assert_eq!(
            Trees.export_roots(&w)?.into_iter().collect::<HashSet<_>>(),
            expected.into_iter().collect()
        );
        assert_eq!(Trees.selected(&w), Some(current));
    }
    Transforms.delete_branch(&mut w, marked, |_, _| Ok(()))?;
    assert_eq!(Trees.export_roots(&w)?, [current]);
    editor.change_marks(&mut w, Marks::Clear)?;
    assert_eq!(Trees.selected(&w), None);
    assert!(Trees.export_roots(&w).is_err());
    Ok(())
}

#[test]
fn toolbar_creates_a_fitted_clip_operation() -> anyhow::Result<()> {
    use egui::{Event, PointerButton};
    use rayweft_view::{
        scene::{Geometry, Node, Primitive},
        transforms::{SceneChange, Transforms, clips::clip},
    };

    for (label, marked) in [
        ("新建裁剪框", false),
        ("按选中建框", false),
        ("按选中建框并绑定", false),
        ("按选中建框并绑定", true),
    ] {
        let mut w = World::new();
        let mesh = w
            .spawn((
                Node {
                    source_index: 0,
                    parent: None,
                    local: Mat4::IDENTITY,
                    global: Mat4::IDENTITY,
                },
                Geometry(
                    vec![Primitive {
                        positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
                        indices: vec![0, 1, 2],
                        normals: vec![],
                        uv: vec![],
                        image: None,
                        color: [1.; 4],
                        material: None,
                    }]
                    .into(),
                ),
            ))
            .id();
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        let mut active = mesh;
        if marked {
            let global = Mat4::from_translation(glam::Vec3::X * 100.);
            let node = Node {
                source_index: 1,
                parent: None,
                local: global,
                global,
            };
            active = w
                .spawn((node, w.get::<Geometry>(mesh).unwrap().clone()))
                .id();
            editor.change_marks(&mut w, Marks::Toggle(mesh))?;
        }
        let mut outline = Outline {
            selected: Some(active),
            ..Default::default()
        };
        let mut draw = |events: Vec<Event>| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    Trees.get(&mut w);
                    outline.toolbar(ui, &w, Some(&editor));
                },
            )
        };
        let _ = draw(vec![]);
        let shown = draw(vec![]);
        let pos = text_center(&shown, label);
        for pressed in [true, false] {
            let _ = draw(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
        let Some(Action::Operation(operation)) = outline.action.take() else {
            panic!("{label}按钮没有生成文档操作")
        };
        let outcome = operation.execute(&Transforms, &mut w, &mut |_, change| {
            assert!(matches!(change, SceneChange::Inserted(_)));
            Ok((1, false))
        })?;
        let id = outcome.created.expect("按钮操作应返回新框实体");
        let config = clip(&w, id).expect("新建实体应带裁剪配置");
        let (lower, upper) = config.shape.bounds();
        assert!(lower.iter().all(Option::is_some));
        assert!(upper.iter().all(Option::is_some));
        assert!(lower.iter().zip(upper.iter()).all(|(lo, hi)| lo < hi));
        if label == "按选中建框并绑定" {
            assert_eq!(config.filter.include, Some([mesh].into()));
            assert_eq!(w.get::<Node>(id).unwrap().global.w_axis.x, 0.);
        } else {
            assert!(config.filter.include.is_none());
        }
    }
    Ok(())
}

#[test]
fn range_tracks_visible_entities_and_never_adds_the_focused_box() -> anyhow::Result<()> {
    use rayweft_view::transforms::Transforms;
    let mut w = World::new();
    let group = Transforms.group(&mut w, None, "左侧")?;
    let hidden = Transforms.group(&mut w, Some(group), "折叠后隐藏")?;
    let current = Transforms.group(&mut w, None, "当前项")?;
    let end = Transforms.group(&mut w, None, "右侧")?;
    let tree = Trees.get(&mut w);
    let mut o = Outline {
        selected: Some(current),
        ..Default::default()
    };
    o.rebuild(tree);
    assert!(
        matches!(o.mark_rows(o.positions[&hidden], false, true), Marks::Toggle(id) if id == hidden)
    );
    o.collapsed.insert(group);
    o.rebuild(tree);
    assert!(matches!(o.mark_rows(o.positions[&end], true, true), Marks::Toggle(id) if id == end));
    assert!(
        matches!(o.mark_rows(o.positions[&group], true, true), Marks::Extend(ids) if ids == [group, end])
    );
    o.filter = "侧".into();
    o.rebuild(tree);
    assert!(
        matches!(o.mark_rows(o.positions[&group], true, false), Marks::Extend(ids) if ids == [group, end])
    );
    Ok(())
}

#[test]
#[ignore = "十万节点定位计时"]
fn large_selection() {
    let mut w = World::new();
    let mut ids = Vec::new();
    for i in 0..100000 {
        ids.push(
            w.spawn(Node {
                source_index: i,
                parent: if i == 0 {
                    None
                } else {
                    Some(ids[(i - 1) / 16])
                },
                local: Mat4::IDENTITY,
                global: Mat4::IDENTITY,
            })
            .id(),
        );
    }
    let start = std::time::Instant::now();
    let t = Trees.get(&mut w);
    let build = start.elapsed();
    let mut o = Outline::default();
    let start = std::time::Instant::now();
    o.rebuild(t);
    let index = start.elapsed();
    assert_eq!(o.visible.len(), ids.len());
    let start = std::time::Instant::now();
    for i in 0..10000 {
        let id = ids[(7919 * i) % ids.len()];
        o.reveal(t, id);
        assert_eq!(o.visible[o.positions[&id]].0, id);
    }
    let elapsed = start.elapsed();
    eprintln!("100k forest={build:?} visible={index:?} reveal_10k={elapsed:?}");
    o.collapsed.insert(ids[0]);
    o.rebuild(t);
    assert_eq!(o.visible.len(), 1);
    o.reveal(t, ids[99999]);
    assert!(o.dirty);
    o.rebuild(t);
    assert!(o.positions.contains_key(&ids[99999]));
}

#[cfg(windows)]
#[test]
fn single_click_replaces_the_previous_export_and_drag_set() -> anyhow::Result<()> {
    use rayweft_view::transforms::Transforms;
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "台灯")?;
    let b = Transforms.group(&mut w, None, "柜子")?;
    let c = Transforms.group(&mut w, None, "椅子")?;
    let mut editor = Editor::default();
    Trees.select(&mut w, a)?;
    editor.focus_entity(Transforms.transform_row(&w, a));
    editor.change_marks(&mut w, Marks::Extend(vec![a, b]))?;
    Trees.select(&mut w, c)?;
    editor.focus_entity(Transforms.transform_row(&w, c));
    editor.prepare_targets(&Trees, &mut w);
    assert!(editor.showing_entity(Some(c)));
    assert_eq!(Trees.export_roots(&w)?, [c]);
    assert_eq!(
        editor.outline_roots(Trees.selected(&w)).collect::<Vec<_>>(),
        [c]
    );
    Ok(())
}

#[test]
fn tree_click_shift_ctrl_and_plain_reselect_share_one_set() -> anyhow::Result<()> {
    use egui::{Event, Modifiers as Keys, PointerButton};
    use rayweft_view::transforms::Transforms;
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲柜")?;
    let b = Transforms.group(&mut w, None, "乙桌")?;
    let c = Transforms.group(&mut w, None, "丙椅")?;
    let mut editor = Editor::default();
    let mut outline = Outline::default();
    outline.invalidate();
    let ctx = egui::Context::default();
    let mut click = |label: &str, keys: Keys| -> anyhow::Result<HashSet<Entity>> {
        let mut hit = None;
        let mut draw = |events: Vec<Event>| {
            crate::ui_frame::run(
                &ctx,
                egui::RawInput {
                    events: std::iter::once(Event::ModifiersChanged(keys))
                        .chain(events)
                        .collect(),
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(460., 900.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    hit = outline.show(ui, &mut w, None, Some(&editor));
                },
            )
        };
        let _ = draw(vec![]);
        let pos = text_center(&draw(vec![]), label);
        for pressed in [true, false] {
            let _ = draw(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: keys,
                },
            ]);
        }
        if let Some(id) = hit {
            Trees.select(&mut w, id)?;
            outline.reveal(Trees.get(&mut w), id);
            editor.focus_entity(Transforms.transform_row(&w, id));
            editor.sync_selection(&w);
        } else {
            let change = outline
                .marks
                .take()
                .unwrap_or_else(|| panic!("行点击没有产生事件：{label} {keys:?} {pos:?}"));
            editor.change_marks(&mut w, change)?;
        }
        let primary = Trees.selected(&w);
        assert!(editor.showing_entity(primary));
        let members = Trees.members(&w).collect::<HashSet<_>>();
        assert_eq!(members, editor.outline_roots(primary).collect());
        assert_eq!(members.len(), editor.checked_count());
        Ok(members)
    };
    assert_eq!(click("甲柜", Keys::NONE)?, [a].into());
    assert_eq!(click("丙椅", Keys::SHIFT)?, [a, b, c].into());
    assert_eq!(click("甲柜", Keys::CTRL)?, [b, c].into());
    assert_eq!(click("乙桌", Keys::NONE)?, [b].into());
    assert_eq!(click("丙椅", Keys::CTRL)?, [b, c].into());
    assert_eq!(click("清空选择", Keys::NONE)?, HashSet::new());
    Ok(())
}

#[cfg(windows)]
#[test]
fn tree_right_click_requests_row_target_without_changing_selection() -> anyhow::Result<()> {
    use egui::{Event, PointerButton};
    use rayweft_view::transforms::Transforms;
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲柜")?;
    let b = Transforms.group(&mut w, None, "乙桌")?;
    let mut editor = Editor::default();
    Trees.select(&mut w, a)?;
    editor.focus_entity(Transforms.transform_row(&w, a));
    editor.change_marks(&mut w, Marks::Toggle(b))?;
    let mut outline = Outline::default();
    outline.invalidate();
    let ctx = egui::Context::default();
    let mut frame = |events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(460., 900.),
                )),
                ..Default::default()
            },
            |ui| {
                let _ = outline.show(ui, &mut w, None, Some(&editor));
            },
        )
    };
    let _ = frame(vec![]);
    let row = text_center(&frame(vec![]), "乙桌");
    for pressed in [true, false] {
        let _ = frame(vec![
            Event::PointerMoved(row),
            Event::PointerButton {
                pos: row,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
    let shown = frame(vec![]);
    let menu = text_center(&shown, "另存选中…");
    for pressed in [true, false] {
        let _ = frame(vec![
            Event::PointerMoved(menu),
            Event::PointerButton {
                pos: menu,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
    assert_eq!(outline.save_row, Some(b));
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b].into());
    Ok(())
}
