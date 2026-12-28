//! 树、属性与固定面板共用同一份选择契约；裁剪候选、右键另存和摆放原点各自有明确目标。
use super::*;
use crate::outliner::Outline;
use bevy_ecs::world::World;
use egui::{Event, Modifiers as Keys, PointerButton, Pos2};
use glam::Mat4;
use rayweft_view::{
    clipping::ClipVolume,
    hierarchy::Trees,
    scene::Node,
    transforms::{Transforms, clips::Clip, modifiers::Modifiers},
};
use std::collections::HashSet;
use std::sync::Arc;

fn text_position(frame: &egui::FullOutput, matches: impl Fn(&str) -> bool) -> Option<Pos2> {
    fn locate(shape: &egui::Shape, matches: &dyn Fn(&str) -> bool) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(text) if matches(text.galley.text()) => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(items) => items.iter().find_map(|item| locate(item, matches)),
            _ => None,
        }
    }
    // 同一文案可能同时出现在工具栏按钮和右键菜单里；取更靠下的那个（菜单项）。
    frame
        .shapes
        .iter()
        .filter_map(|s| locate(&s.shape, &matches).filter(|p| s.clip_rect.contains(*p)))
        .max_by(|a, b| a.y.total_cmp(&b.y))
}

fn text_center(frame: &egui::FullOutput, expected: &str) -> Pos2 {
    text_position(frame, |text| text == expected)
        .unwrap_or_else(|| panic!("未找到可见文本：{expected}"))
}

fn primary_click(draw: &mut impl FnMut(Vec<Event>) -> egui::FullOutput, pos: Pos2) {
    for pressed in [true, false] {
        let _ = draw(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Keys::NONE,
            },
        ]);
    }
}

fn tree_frame(
    ctx: &egui::Context,
    outline: &mut Outline,
    w: &mut World,
    editor: &Editor,
    events: Vec<Event>,
) -> (egui::FullOutput, Option<bevy_ecs::entity::Entity>) {
    let mut clicked = None;
    let frame = crate::ui_frame::run(
        ctx,
        egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(480., 900.),
            )),
            ..Default::default()
        },
        |ui| {
            clicked = outline.show(ui, w, None, Some(editor));
        },
    );
    (frame, clicked)
}

fn apply_tree(
    outline: &mut Outline,
    w: &mut World,
    editor: &mut Editor,
    clicked: Option<bevy_ecs::entity::Entity>,
) {
    if let Some(change) = outline.marks.take() {
        editor.change_marks(w, change).unwrap();
    } else if let Some(id) = clicked {
        Trees.select(w, id).unwrap();
        outline.reveal(Trees.get(w), id);
        editor.focus_entity(Transforms.transform_row(w, id));
        editor.sync_selection(w);
    }
}

fn tree_click(
    ctx: &egui::Context,
    outline: &mut Outline,
    w: &mut World,
    editor: &mut Editor,
    label: &str,
    keys: Keys,
) {
    let _ = tree_frame(ctx, outline, w, editor, vec![]);
    let (frame, _) = tree_frame(ctx, outline, w, editor, vec![]);
    let pos = text_center(&frame, label);
    let mut clicked = None;
    for pressed in [true, false] {
        let (_, hit) = tree_frame(
            ctx,
            outline,
            w,
            editor,
            vec![
                Event::ModifiersChanged(keys),
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: keys,
                },
            ],
        );
        if hit.is_some() {
            clicked = hit;
        }
    }
    apply_tree(outline, w, editor, clicked);
}

fn tree_checkbox(
    ctx: &egui::Context,
    outline: &mut Outline,
    w: &mut World,
    editor: &mut Editor,
    label: &str,
) {
    let _ = tree_frame(ctx, outline, w, editor, vec![]);
    let (frame, _) = tree_frame(ctx, outline, w, editor, vec![]);
    let row = text_center(&frame, label);
    let pos = frame
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Rect(r)
                if (r.rect.center().y - row.y).abs() < 4. && r.rect.width() < 30. =>
            {
                Some(r.rect.center())
            }
            _ => None,
        })
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .expect("未找到行末复选框");
    let mut clicked = None;
    for pressed in [true, false] {
        let (_, hit) = tree_frame(
            ctx,
            outline,
            w,
            editor,
            vec![
                Event::ModifiersChanged(Keys::NONE),
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Keys::NONE,
                },
            ],
        );
        if hit.is_some() {
            clicked = hit;
        }
    }
    apply_tree(outline, w, editor, clicked);
}

fn tree_context_save(
    ctx: &egui::Context,
    outline: &mut Outline,
    w: &mut World,
    editor: &Editor,
    label: &str,
) {
    let _ = tree_frame(ctx, outline, w, editor, vec![]);
    let (frame, _) = tree_frame(ctx, outline, w, editor, vec![]);
    let pos = text_center(&frame, label);
    for pressed in [true, false] {
        let _ = tree_frame(
            ctx,
            outline,
            w,
            editor,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Keys::NONE,
                },
            ],
        );
    }
    let (frame, clicked) = tree_frame(ctx, outline, w, editor, vec![]);
    assert!(clicked.is_none(), "右键不能触发普通行点击");
    let menu = text_position(&frame, |text| text == "另存选中…").expect("树行右键菜单未出现");
    for pressed in [true, false] {
        let _ = tree_frame(
            ctx,
            outline,
            w,
            editor,
            vec![
                Event::PointerMoved(menu),
                Event::PointerButton {
                    pos: menu,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Keys::NONE,
                },
            ],
        );
    }
}

fn props_frame(ctx: &egui::Context, editor: &mut Editor, events: Vec<Event>) -> egui::FullOutput {
    crate::ui_frame::run(
        ctx,
        egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(420., 900.),
            )),
            ..Default::default()
        },
        |ui| {
            editor.show(ui, |_| panic!("未点击取中心时不应读取选集"));
        },
    )
}

fn props_context_save(ctx: &egui::Context, editor: &mut Editor, title: &str) {
    let _ = props_frame(ctx, editor, vec![]);
    let frame = props_frame(ctx, editor, vec![]);
    let pos = text_position(&frame, |text| text.starts_with(title)).expect("属性标题未出现");
    for pressed in [true, false] {
        let _ = props_frame(
            ctx,
            editor,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Keys::NONE,
                },
            ],
        );
    }
    let frame = props_frame(ctx, editor, vec![]);
    let menu = text_position(&frame, |text| text == "另存选中…").expect("属性右键菜单未出现");
    primary_click(&mut |events| props_frame(ctx, editor, events), menu);
}

fn main_frame(ctx: &egui::Context, main: &mut Editor, events: Vec<Event>) -> egui::FullOutput {
    crate::ui_frame::run(
        ctx,
        egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(420., 900.),
            )),
            ..Default::default()
        },
        |ui| {
            main.show(ui, |_| panic!("未点击取中心时不应读取选集"));
        },
    )
}

fn pin_frame(
    ctx: &egui::Context,
    pin: &mut Pinned,
    w: &mut World,
    main: &Editor,
    modifiers: &Arc<Modifiers>,
    events: Vec<Event>,
) -> egui::FullOutput {
    crate::ui_frame::run(
        ctx,
        egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(420., 900.),
            )),
            ..Default::default()
        },
        |ui| {
            pin.show(ui, w, main, modifiers);
        },
    )
}

#[test]
fn tree_checkbox_ctrl_shift_and_undo_share_one_selection() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲柜")?;
    let b = Transforms.group(&mut w, None, "乙桌")?;
    let c = Transforms.group(&mut w, None, "丙椅")?;
    let mut editor = Editor::default();
    let mut outline = Outline::default();
    outline.invalidate();
    let ctx = egui::Context::default();

    tree_click(&ctx, &mut outline, &mut w, &mut editor, "甲柜", Keys::NONE);
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a].into());
    tree_checkbox(&ctx, &mut outline, &mut w, &mut editor, "乙桌");
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b].into());
    assert!(editor.checked(a) && editor.checked(b));
    tree_click(&ctx, &mut outline, &mut w, &mut editor, "甲柜", Keys::CTRL);
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [b].into());
    assert_eq!(Trees.selected(&w), Some(b));
    assert!(editor.showing_entity(Some(b)));
    tree_click(&ctx, &mut outline, &mut w, &mut editor, "丙椅", Keys::SHIFT);
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b, c].into());
    assert_eq!(Trees.selected(&w), Some(b));
    tree_checkbox(&ctx, &mut outline, &mut w, &mut editor, "乙桌");
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, c].into());
    // 主项移除后按 ECS 集合顺序接替，实体的排序键不保证是创建顺序。
    let primary = Trees.members(&w).next().unwrap();
    assert_eq!(Trees.selected(&w), Some(primary));
    assert!(editor.showing_entity(Some(primary)));
    assert!(editor.checked(a) && !editor.checked(b) && editor.checked(c));

    // 撤销删除时停放项不算选中；恢复后回到同一选集，重做再排除。
    Transforms.delete_branch(&mut w, c, |_, _| Ok(()))?;
    editor.sync_selection(&w);
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a].into());
    assert!(!editor.checked(c));
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    editor.sync_selection(&w);
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, c].into());
    assert!(editor.checked(c));
    Transforms.replay_with(&mut w, true, |_, _| Ok(()))?;
    editor.sync_selection(&w);
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a].into());
    Ok(())
}

#[test]
fn clip_candidates_are_not_selection_or_export() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲板")?;
    let b = Transforms.group(&mut w, None, "乙板")?;
    let (clip_id, ()) = Transforms.create_clip(
        &mut w,
        "当前框",
        Mat4::IDENTITY,
        Clip {
            shape: ClipVolume::new([Some(-1.); 3], [Some(1.); 3])?,
            enabled: true,
            filter: Default::default(),
        },
        |_, _| Ok(()),
    )?;
    let mut editor = Editor::default();
    Trees.select(&mut w, clip_id)?;
    editor.focus_entity(Transforms.transform_row(&w, clip_id));
    editor.sync_selection(&w);
    let mut outline = Outline::default();
    outline.invalidate();
    outline.reveal(Trees.get(&mut w), clip_id);
    let ctx = egui::Context::default();

    tree_checkbox(&ctx, &mut outline, &mut w, &mut editor, "甲板");
    assert_eq!(Trees.members(&w).collect::<Vec<_>>(), [clip_id]);
    assert_eq!(Trees.candidates(&w).collect::<HashSet<_>>(), [a].into());
    assert!(Trees.editing_filter(&w));
    assert!(editor.checked(a) && !editor.checked(clip_id));
    let error = editor.export_roots(&w).unwrap_err().to_string();
    assert!(error.contains("裁剪框"), "{error}");

    tree_checkbox(&ctx, &mut outline, &mut w, &mut editor, "乙板");
    assert_eq!(Trees.candidates(&w).collect::<HashSet<_>>(), [a, b].into());
    assert_eq!(Trees.members(&w).collect::<Vec<_>>(), [clip_id]);

    tree_click(
        &ctx,
        &mut outline,
        &mut w,
        &mut editor,
        "清空候选",
        Keys::NONE,
    );
    assert!(Trees.candidates(&w).next().is_none());
    assert!(Trees.editing_filter(&w));
    assert_eq!(Trees.selected(&w), Some(clip_id));
    assert_eq!(Trees.members(&w).collect::<Vec<_>>(), [clip_id]);

    // 回到普通行后候选模式退出，另存取的就是这个模型。
    tree_click(&ctx, &mut outline, &mut w, &mut editor, "甲板", Keys::NONE);
    assert!(!Trees.editing_filter(&w));
    assert!(Trees.candidates(&w).next().is_none());
    assert_eq!(Trees.members(&w).collect::<Vec<_>>(), [a]);
    assert_eq!(editor.export_roots(&w)?, [a]);
    Ok(())
}

#[test]
fn tree_context_menu_requests_row_without_touching_multi_selection() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲柜")?;
    let b = Transforms.group(&mut w, None, "乙桌")?;
    let c = Transforms.group(&mut w, None, "丙椅")?;
    let mut editor = Editor::default();
    Trees.select(&mut w, a)?;
    editor.focus_entity(Transforms.transform_row(&w, a));
    editor.change_marks(&mut w, Marks::Toggle(b))?;
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b].into());
    let mut outline = Outline::default();
    outline.invalidate();
    let ctx = egui::Context::default();

    tree_context_save(&ctx, &mut outline, &mut w, &editor, "甲柜");
    assert_eq!(outline.save_row, Some(a));
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b].into());
    outline.save_row = None;
    tree_context_save(&ctx, &mut outline, &mut w, &editor, "丙椅");
    assert_eq!(outline.save_row, Some(c));
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b].into());
    Ok(())
}

#[test]
fn property_context_menu_exports_displayed_row_not_stale_selection() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲柜")?;
    let b = Transforms.group(&mut w, None, "乙桌")?;
    let mut editor = Editor::default();
    Trees.select(&mut w, a)?;
    editor.focus_entity(Transforms.transform_row(&w, a));
    editor.change_marks(&mut w, Marks::Toggle(b))?;
    let ctx = egui::Context::default();

    props_context_save(&ctx, &mut editor, "组合 · 甲柜");
    assert!(matches!(editor.save_request.take(), Some(SaveRequest::Row(id)) if id == a));
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b].into());

    // 属性窗显示的是另一行，而主选仍是 a；右键只能导出正在显示的行。
    Trees.select(&mut w, a)?;
    editor.focus_entity(Transforms.transform_row(&w, b));
    props_context_save(&ctx, &mut editor, "组合 · 乙桌");
    assert!(matches!(editor.save_request.take(), Some(SaveRequest::Row(id)) if id == b));
    assert_eq!(Trees.selected(&w), Some(a));
    Ok(())
}

#[test]
fn pinned_context_menu_exports_frozen_members_not_main_selection() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲柜")?;
    let b = Transforms.group(&mut w, None, "乙桌")?;
    let c = Transforms.group(&mut w, None, "丙椅")?;
    let mut main = Editor::default();
    Trees.select(&mut w, a)?;
    main.focus_entity(Transforms.transform_row(&w, a));
    main.change_marks(&mut w, Marks::Toggle(b))?;
    let ctx = egui::Context::default();
    let _ = main_frame(&ctx, &mut main, vec![]);
    let frame = main_frame(&ctx, &mut main, vec![]);
    let bind = text_center(&frame, "绑定所选 2 项");
    primary_click(&mut |events| main_frame(&ctx, &mut main, events), bind);
    let mut pin = main.take_pin(&mut w)?.expect("未生成绑定副本");

    // 主选改到外部对象后，固定窗仍只认自己冻结的成员。
    main.change_marks(&mut w, Marks::Clear)?;
    main.change_marks(&mut w, Marks::Toggle(c))?;
    main.focus_entity(Transforms.transform_row(&w, c));
    let modifiers = Arc::new(Modifiers::default());
    assert!(pin.sync(&w, &main, &modifiers).is_some());
    let _ = pin_frame(&ctx, &mut pin, &mut w, &main, &modifiers, vec![]);
    let frame = pin_frame(&ctx, &mut pin, &mut w, &main, &modifiers, vec![]);
    let title =
        text_position(&frame, |text| text.starts_with("组合 · 甲柜")).expect("固定面板标题");
    for pressed in [true, false] {
        let _ = pin_frame(
            &ctx,
            &mut pin,
            &mut w,
            &main,
            &modifiers,
            vec![
                Event::PointerMoved(title),
                Event::PointerButton {
                    pos: title,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Keys::NONE,
                },
            ],
        );
    }
    let frame = pin_frame(&ctx, &mut pin, &mut w, &main, &modifiers, vec![]);
    let menu = text_position(&frame, |text| text == "另存选中…").expect("固定面板右键菜单未出现");
    for pressed in [true, false] {
        let _ = pin_frame(
            &ctx,
            &mut pin,
            &mut w,
            &main,
            &modifiers,
            vec![
                Event::PointerMoved(menu),
                Event::PointerButton {
                    pos: menu,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Keys::NONE,
                },
            ],
        );
    }
    match pin.editor.save_request.take() {
        Some(SaveRequest::Handles(handles)) => {
            let expected: HashSet<_> = [a, b].iter().map(|id| id.to_bits().to_string()).collect();
            assert_eq!(handles.into_iter().collect::<HashSet<_>>(), expected);
        }
        other => panic!("固定面板应导出绑定成员：{other:?}"),
    }
    assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [c].into());
    Ok(())
}

#[test]
fn placement_pivot_updates_single_and_multi_handles_and_resets_on_reselect() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲")?;
    let b = Transforms.group(&mut w, None, "乙")?;
    {
        let mut node = w.get_mut::<Node>(a).unwrap();
        node.local = Mat4::from_translation(glam::Vec3::X);
        node.global = node.local;
    }
    {
        let mut node = w.get_mut::<Node>(b).unwrap();
        node.local = Mat4::from_translation(glam::Vec3::Y);
        node.global = node.local;
    }
    let mut editor = Editor::default();
    Trees.select(&mut w, a)?;
    editor.focus_entity(Transforms.transform_row(&w, a));
    editor.sync_selection(&w);
    assert_eq!(
        editor.world_pivot(editor.row.as_ref().unwrap()),
        [1., 0., 0.]
    );
    editor.set_placement_pivot([2., 3., 4.]);
    assert_eq!(
        editor.world_pivot(editor.row.as_ref().unwrap()),
        [2., 3., 4.]
    );
    assert_eq!(editor.pivot_mode, PivotMode::Fixed);

    editor.change_marks(&mut w, Marks::Toggle(b))?;
    assert!(editor.targets_group());
    editor.set_placement_pivot([5., 6., 7.]);
    assert_eq!(
        editor.world_pivot(editor.row.as_ref().unwrap()),
        [5., 6., 7.]
    );
    assert_eq!(editor.pivot, [5., 6., 7.]);
    assert_eq!(editor.pivot_mode, PivotMode::Fixed);

    // 多选改成另一组多选时也要清掉上组挂点，而不是继续沿用旧枢轴。
    let c = Transforms.group(&mut w, None, "丙")?;
    editor.change_marks(&mut w, Marks::Toggle(c))?;
    assert!(editor.placement.is_none());
    assert_eq!(editor.pivot, [1., 0., 0.]);
    editor.set_placement_pivot([5., 6., 7.]);

    // 改选后回到新选集的默认枢轴。
    Trees.select(&mut w, b)?;
    editor.sync_selection(&w);
    let expected = editor.row.as_ref().unwrap().world_position;
    assert_eq!(expected, [0., 1., 0.]);
    assert_eq!(editor.world_pivot(editor.row.as_ref().unwrap()), expected);
    assert!(editor.placement.is_none());
    Ok(())
}
