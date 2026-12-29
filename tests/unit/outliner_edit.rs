use super::*;
use egui::{Event, Key, Modifiers, PointerButton};
use rayweft_view::transforms::Transforms;

#[path = "outliner_drag.rs"]
mod drag_tests;

fn key(key: Key, modifiers: Modifiers, repeat: bool) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        modifiers,
        repeat,
    }
}

#[derive(Default)]
struct Frame {
    ctx: egui::Context,
    outline: Outline,
    editor: Editor,
    clicked: Option<Entity>,
}

impl Frame {
    fn paint(&mut self, w: &mut World, events: Vec<Event>) -> egui::FullOutput {
        crate::ui_frame::run(
            &self.ctx,
            egui::RawInput {
                events,
                focused: true,
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(480., 860.),
                )),
                ..Default::default()
            },
            |ui| {
                self.clicked = self.outline.show(ui, w, None, Some(&self.editor));
            },
        )
    }

    fn click(&mut self, w: &mut World, label: &str) {
        self.paint(w, vec![]);
        let pos = text_center(&self.paint(w, vec![]), label);
        for pressed in [true, false] {
            self.paint(
                w,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    }
}

#[test]
fn tree_button_and_delete_key_freeze_members_even_when_hidden() -> anyhow::Result<()> {
    for button in [true, false] {
        let mut w = World::new();
        let desk = Transforms.group(&mut w, None, "桌组")?;
        let cup = Transforms.group(&mut w, Some(desk), "杯")?;
        let pot = Transforms.group(&mut w, Some(desk), "壶")?;
        let lamp = Transforms.group(&mut w, None, "灯")?;
        let mut f = Frame::default();
        // 故意保留空的属性勾选缓存，验证没有用 UI 投影代替真实选择。
        Trees.mark(&mut w, Marks::Extend(vec![desk, cup, lamp]))?;
        if button {
            f.outline.filter = "桌组".into();
        } else {
            f.outline.collapsed.insert(desk);
        }
        f.outline.invalidate();
        if button {
            f.click(&mut w, "删除…");
        } else {
            f.paint(&mut w, vec![key(Key::Delete, Modifiers::NONE, false)]);
        }
        assert!(f.outline.edit_modal() && f.outline.action.is_none());
        f.paint(&mut w, vec![]);
        let page = f.paint(&mut w, vec![]);
        text_center(&page, "选中 3 项，删除 2 个分支，共 4 个节点。");
        let hidden = if button { 3 } else { 2 };
        text_center(&page, &format!("其中 {hidden} 个节点因折叠或搜索未显示。"));
        f.click(&mut w, "确认删除");
        let Some(Action::DeleteSelection(plan)) = f.outline.action.take() else {
            panic!("应当整批确认")
        };
        assert_eq!(
            plan.affected().iter().copied().collect::<HashSet<_>>(),
            [desk, cup, pot, lamp].into()
        );
        Transforms.commit_deletion(&mut w, plan, |_, _| Ok(()))?;
        f.paint(&mut w, vec![]);
        assert!(!f.outline.edit_modal() && f.outline.action.is_none());
        assert_eq!(Trees.members(&w).count(), 0);
        Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
        assert_eq!(Trees.members(&w).count(), 3);
    }
    Ok(())
}

#[test]
fn rename_repeat_and_escape_do_not_issue_destructive_actions() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "主项")?;
    let b = Transforms.group(&mut w, None, "另一项")?;
    Trees.mark(&mut w, Marks::Extend(vec![a, b]))?;
    let mut f = Frame::default();
    f.paint(&mut w, vec![]);
    let name = egui::Id::new(("tree-name", Some(a)));
    f.ctx.memory_mut(|m| m.request_focus(name));
    f.paint(
        &mut w,
        vec![
            key(Key::Delete, Modifiers::NONE, false),
            key(Key::G, Modifiers::CTRL, false),
        ],
    );
    assert!(!f.outline.edit_modal() && f.outline.action.is_none());
    f.ctx.memory_mut(|m| m.surrender_focus(name));
    f.click(&mut w, "删除…");
    assert!(f.outline.edit_modal());
    f.paint(&mut w, vec![key(Key::Escape, Modifiers::NONE, false)]);
    f.paint(&mut w, vec![key(Key::Delete, Modifiers::NONE, true)]);
    assert!(!f.outline.edit_modal() && f.outline.action.is_none());
    assert_eq!(Trees.members(&w).count(), 2);
    Ok(())
}

#[test]
fn ctrl_g_and_toolbar_reuse_the_name_and_warn_for_a_single_effective_root() -> anyhow::Result<()> {
    for nested in [true, false] {
        let mut w = World::new();
        let a = Transforms.group(&mut w, None, "书桌")?;
        let b = Transforms.group(&mut w, nested.then_some(a), "台灯")?;
        Trees.mark(&mut w, Marks::Extend(vec![a, b]))?;
        let mut f = Frame::default();
        f.paint(&mut w, vec![]);
        f.outline.name = "书房".into();
        if nested {
            f.click(&mut w, "用所选对象建组");
            assert!(f.outline.edit_modal() && f.outline.action.is_none());
            f.click(&mut w, "确认建组");
        } else {
            f.paint(&mut w, vec![key(Key::G, Modifiers::CTRL, false)]);
        }
        let Some(Action::Operation(op)) = f.outline.action.take() else {
            panic!("未发出建组请求")
        };
        let out = op.execute(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?;
        let group = out.created.expect("返回新组");
        let tree = Trees.get(&mut w);
        assert_eq!(tree.nodes[&group].name.as_ref(), "书房");
        assert_eq!(tree.nodes[&a].parent, Some(group));
        assert_eq!(tree.nodes[&b].parent, Some(if nested { a } else { group }));
    }
    Ok(())
}

#[test]
fn clip_candidates_are_never_structural_targets() -> anyhow::Result<()> {
    use rayweft_view::{clipping::ClipVolume, transforms::clips::Clip};
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "候选")?;
    let (clip, ()) = Transforms.create_clip(
        &mut w,
        "框",
        Mat4::IDENTITY,
        Clip {
            enabled: true,
            shape: ClipVolume::new([Some(-1.), None, None], [Some(1.), None, None])?,
            filter: Default::default(),
        },
        |_, _| Ok(()),
    )?;
    Trees.select(&mut w, clip)?;
    Trees.mark(&mut w, Marks::Toggle(a))?;
    let mut f = Frame::default();
    let frame = f.press_row(&mut w, "候选");
    let to = text_center(&frame, "框");
    f.paint(&mut w, vec![Event::PointerMoved(to)]);
    assert!(!f.outline.drag.active());
    f.pointer(&mut w, to, false);
    assert!(f.outline.action.is_none());
    f.paint(
        &mut w,
        vec![
            key(Key::Delete, Modifiers::NONE, false),
            key(Key::G, Modifiers::CTRL, false),
        ],
    );
    assert!(!f.outline.edit_modal() && f.outline.action.is_none());
    f.click(&mut w, "删除此框…");
    f.click(&mut w, "确认删除");
    let Some(Action::DeleteSelection(plan)) = f.outline.action.take() else {
        panic!("未确认删框")
    };
    assert_eq!(plan.affected(), [clip]);
    Transforms.commit_deletion(&mut w, plan, |_, _| Ok(()))?;
    assert!(w.get::<Node>(a).is_some());
    Trees.select(&mut w, a)?;
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert!(Trees.editing_filter(&w));
    assert_eq!(Trees.selected(&w), Some(clip));
    assert_eq!(Trees.candidates(&w).collect::<Vec<_>>(), [a]);
    Ok(())
}

#[test]
fn move_button_keeps_original_batch_while_choosing_a_new_parent() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "桌组")?;
    let b = Transforms.group(&mut w, None, "椅")?;
    let cup = Transforms.group(&mut w, Some(a), "杯")?;
    let target = Transforms.group(&mut w, None, "客厅")?;
    Trees.mark(&mut w, Marks::Extend(vec![b, cup, a]))?;
    let mut f = Frame::default();
    f.click(&mut w, "移动");
    Trees.select(&mut w, target)?;
    f.click(&mut w, "挂到所选节点");
    let Some(Action::Operation(op)) = f.outline.action.take() else {
        panic!("未发出批量重挂请求")
    };
    op.run(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?;
    for id in [a, b] {
        assert_eq!(w.get::<Node>(id).unwrap().parent, Some(target));
    }
    assert_eq!(w.get::<Node>(cup).unwrap().parent, Some(a));
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert_eq!(w.get::<Node>(a).unwrap().parent, None);
    assert_eq!(w.get::<Node>(b).unwrap().parent, None);
    Ok(())
}
