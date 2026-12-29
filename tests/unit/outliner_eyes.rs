//! 树头显示状态与树行眼睛：走真实 egui 输入帧，操作一律经 Action::Operation 派发。
use super::*;
use egui::{Event, Modifiers, PointerButton};
use rayweft_view::{
    camera::{Orbit, ViewEdit, Views},
    display::{self, Rule},
    transforms::{CameraEdit, Transforms, operation::Operation},
};

#[derive(Default)]
struct EyeFrame {
    ctx: egui::Context,
    outline: Outline,
    editor: Editor,
    clicked: Option<Entity>,
}

impl EyeFrame {
    fn paint(&mut self, w: &mut World, events: Vec<Event>) -> egui::FullOutput {
        crate::ui_frame::run(
            &self.ctx,
            egui::RawInput {
                events,
                focused: true,
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(520., 1100.),
                )),
                ..Default::default()
            },
            |ui| {
                self.clicked = self.outline.show(ui, w, None, Some(&self.editor));
            },
        )
    }

    fn settle(&mut self, w: &mut World) -> egui::FullOutput {
        self.paint(w, vec![]);
        self.paint(w, vec![])
    }

    fn click_at(&mut self, w: &mut World, pos: Pos2) {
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

    fn click(&mut self, w: &mut World, label: &str) {
        let frame = self.settle(w);
        let pos = text_center(&frame, label);
        self.click_at(w, pos);
    }

    fn click_eye(&mut self, w: &mut World, id: Entity) {
        let _ = self.settle(w);
        let response = self
            .ctx
            .read_response(eyes::eye_id(w.id(), id))
            .unwrap_or_else(|| panic!("节点 {id:?} 没有眼睛控件"));
        self.click_at(w, response.rect.center());
    }

    fn operation(&mut self) -> Operation {
        let Some(Action::Operation(op)) = self.outline.action.take() else {
            panic!("没有生成文档操作：{:?}", self.outline.error);
        };
        op
    }
}

fn run(op: Operation, w: &mut World) -> anyhow::Result<()> {
    op.run(&Transforms, w, &mut |_, _| Ok((0, false)))?;
    Ok(())
}

fn camera() -> anyhow::Result<Orbit> {
    Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.).look_at(glam::Vec3::Z * 4., glam::Vec3::ZERO)
}

#[test]
fn eye_click_changes_only_the_rule_and_never_the_selection_or_drag() -> anyhow::Result<()> {
    let mut w = World::new();
    let desk = Transforms.group(&mut w, None, "桌组")?;
    let cup = Transforms.group(&mut w, Some(desk), "茶杯")?;
    let lamp = Transforms.group(&mut w, None, "台灯")?;
    Trees.select(&mut w, desk)?;
    let before = Trees.members(&w).collect::<Vec<_>>();
    let mut f = EyeFrame::default();
    f.click_eye(&mut w, lamp);
    assert_eq!(Trees.selected(&w), Some(desk), "眼睛不改主项");
    assert_eq!(
        Trees.members(&w).collect::<Vec<_>>(),
        before,
        "眼睛不改选集"
    );
    assert!(f.clicked.is_none(), "眼睛点击不是行点击");
    assert!(f.outline.marks.is_none(), "眼睛点击不产生标记变化");
    assert!(
        !f.outline.drag.active() && f.outline.drag.count() == 0,
        "眼睛按下不进入拖动"
    );
    run(f.operation(), &mut w)?;
    assert!(matches!(display::eye(&w, lamp).local, Rule::Hide));
    assert!(!display::eye(&w, lamp).visible);
    assert!(matches!(display::eye(&w, desk).local, Rule::Inherit));
    assert!(display::eye(&w, desk).visible, "兄弟分支不受影响");

    // 隐藏父级挡住子项；单击被挡的子项眼睛只给它自己显式显示。
    f.click_eye(&mut w, desk);
    run(f.operation(), &mut w)?;
    assert!(matches!(display::eye(&w, desk).local, Rule::Hide));
    assert!(!display::eye(&w, cup).visible);
    assert_eq!(display::eye(&w, cup).blocked_by, Some(desk));
    f.click_eye(&mut w, cup);
    run(f.operation(), &mut w)?;
    assert!(matches!(display::eye(&w, cup).local, Rule::Show));
    assert!(!display::eye(&w, cup).visible, "显式显示不能越过隐藏祖先");
    assert_eq!(display::eye(&w, cup).blocked_by, Some(desk));
    assert!(
        matches!(display::eye(&w, desk).local, Rule::Hide),
        "子项显示不抹掉父项隐藏"
    );
    // 关组再开组：父级恢复显示，茶杯的显式显示生效，原本显式隐藏的台灯仍隐藏。
    f.click_eye(&mut w, desk);
    run(f.operation(), &mut w)?;
    assert!(display::eye(&w, desk).visible);
    assert!(display::eye(&w, cup).visible, "祖先显示后显式显示生效");
    assert!(
        !display::eye(&w, lamp).visible,
        "父级恢复可见不抹掉子项自己的隐藏"
    );
    Ok(())
}

#[test]
fn selection_buttons_set_rules_and_restore_inheritance() -> anyhow::Result<()> {
    let mut w = World::new();
    let desk = Transforms.group(&mut w, None, "桌组")?;
    let cup = Transforms.group(&mut w, Some(desk), "茶杯")?;
    let lamp = Transforms.group(&mut w, None, "台灯")?;
    Trees.mark(&mut w, Marks::Extend(vec![desk, lamp]))?;
    let mut f = EyeFrame::default();
    f.click(&mut w, "隐藏所选");
    run(f.operation(), &mut w)?;
    for id in [desk, lamp] {
        assert!(
            matches!(display::eye(&w, id).local, Rule::Hide),
            "整批一次设置"
        );
    }
    assert!(!display::eye(&w, cup).visible, "子项随父级继承隐藏");
    assert!(matches!(display::eye(&w, cup).local, Rule::Inherit));
    f.click(&mut w, "显示所选");
    run(f.operation(), &mut w)?;
    assert!(matches!(display::eye(&w, desk).local, Rule::Show));
    assert!(display::eye(&w, desk).visible);
    f.click(&mut w, "恢复继承");
    run(f.operation(), &mut w)?;
    assert!(matches!(display::eye(&w, desk).local, Rule::Inherit));
    assert!(display::eye(&w, desk).visible);
    assert_eq!(Trees.members(&w).count(), 2, "显示操作不改选区");
    Ok(())
}

#[test]
fn clip_candidate_editing_keeps_display_actions_off_the_candidates() -> anyhow::Result<()> {
    use rayweft_view::{clipping::ClipVolume, transforms::clips::Clip};
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "候选")?;
    let (clip, ()) = Transforms.create_clip(
        &mut w,
        "框",
        glam::Mat4::IDENTITY,
        Clip {
            enabled: true,
            shape: ClipVolume::new([Some(-1.), None, None], [Some(1.), None, None])?,
            filter: Default::default(),
        },
        |_, _| Ok(()),
    )?;
    Trees.select(&mut w, clip)?;
    Trees.mark(&mut w, Marks::Toggle(a))?;
    assert!(Trees.editing_filter(&w));
    let mut f = EyeFrame::default();
    f.click(&mut w, "隐藏所选");
    assert!(f.outline.action.is_none(), "候选编辑期间不给候选设显示规则");
    assert!(matches!(display::eye(&w, a).local, Rule::Inherit));
    // 眼睛仍只改该行的规则，不把候选当选集。
    f.click_eye(&mut w, a);
    run(f.operation(), &mut w)?;
    assert!(matches!(display::eye(&w, a).local, Rule::Hide));
    assert_eq!(Trees.selected(&w), Some(clip));
    assert_eq!(Trees.candidates(&w).collect::<Vec<_>>(), [a]);
    Ok(())
}

#[test]
fn collaboration_busy_covers_press_move_editing_and_dialogs() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "甲柜")?;
    let _ = Transforms.group(&mut w, None, "乙桌")?;
    Trees.select(&mut w, a)?;
    let mut f = EyeFrame::default();
    f.settle(&mut w);
    assert!(!f.outline.collaboration_busy(), "空闲不阻塞协作");

    // 选父级的移动会话。
    f.click(&mut w, "移动");
    assert!(f.outline.collaboration_busy());
    f.click(&mut w, "取消移动");
    assert!(!f.outline.collaboration_busy());

    // 按住树行即已冻结拖动会话，即使还没越过拖动阈值。
    let frame = f.settle(&mut w);
    let pos = text_center(&frame, "乙桌");
    f.paint(
        &mut w,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(f.outline.collaboration_busy(), "按住树行可能成为拖动");
    f.paint(
        &mut w,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(!f.outline.collaboration_busy(), "松手后恢复");

    // 文本框聚焦期间算编辑中。
    let name = egui::Id::new(("tree-name", Some(a)));
    f.ctx.memory_mut(|m| m.request_focus(name));
    f.paint(&mut w, vec![]);
    f.paint(&mut w, vec![]);
    assert!(f.outline.collaboration_busy(), "改名输入中");
    f.ctx.memory_mut(|m| m.surrender_focus(name));
    f.paint(&mut w, vec![]);
    f.paint(&mut w, vec![]);
    assert!(!f.outline.collaboration_busy(), "输入结束");
    Ok(())
}

#[test]
fn grouping_previews_other_states_skips_locally_hidden_children_and_rechecks_revision()
-> anyhow::Result<()> {
    let mut w = World::new();
    let room = Transforms.group(&mut w, None, "客厅")?;
    let lamp = Transforms.group(&mut w, Some(room), "台灯")?;
    let shade = Transforms.group(&mut w, Some(lamp), "灯罩")?;
    let cup = Transforms.group(&mut w, None, "杯子")?;
    let day = display::current(&w);
    run(
        display::operation(&w, display::Edit::Duplicate("夜景".into())),
        &mut w,
    )?;
    run(
        display::operation(&w, display::Edit::Set(vec![room, shade], Rule::Hide)),
        &mut w,
    )?;
    run(display::operation(&w, display::Edit::Switch(day)), &mut w)?;
    Trees.mark(&mut w, Marks::Extend(vec![lamp, cup]))?;
    let mut f = EyeFrame::default();
    f.click(&mut w, "用所选对象建组");
    assert!(f.outline.action.is_none());
    let page = f.settle(&mut w);
    text_center(&page, "建组会改变继承显示");
    text_center(&page, "「夜景」：0 项将隐藏，1 项将显示");
    assert_eq!(display::current(&w), day);
    run(
        display::operation(&w, display::Edit::Rename("白天".into())),
        &mut w,
    )?;
    f.click(&mut w, "确认建组");
    let err = run(f.operation(), &mut w).unwrap_err();
    assert!(err.to_string().contains("显示状态已变化"), "{err:#}");
    assert_eq!(w.get::<Node>(lamp).unwrap().parent, Some(room));
    Ok(())
}

#[test]
fn moving_under_a_hidden_group_previews_inherited_changes_before_commit() -> anyhow::Result<()> {
    let mut w = World::new();
    let room = Transforms.group(&mut w, None, "客厅")?;
    let lamp = Transforms.group(&mut w, None, "台灯")?;
    let _ = Transforms.group(&mut w, None, "茶杯")?;
    run(
        display::operation(&w, display::Edit::Set(vec![room], Rule::Hide)),
        &mut w,
    )?;
    Trees.mark(&mut w, Marks::Extend(vec![lamp]))?;
    let mut f = EyeFrame::default();
    f.click(&mut w, "移动");
    Trees.select(&mut w, room)?;
    f.click(&mut w, "挂到所选节点");
    assert!(f.outline.action.is_none(), "改变继承显示时先预览确认");
    let page = f.settle(&mut w);
    text_center(&page, "重挂会改变继承显示");
    text_center(&page, "1 项将隐藏，0 项将显示：");
    text_center(&page, "隐藏：台灯");
    f.click(&mut w, "确认重挂");
    run(f.operation(), &mut w)?;
    assert_eq!(w.get::<Node>(lamp).unwrap().parent, Some(room));
    assert!(!display::eye(&w, lamp).visible, "继承新父级的隐藏");
    assert!(
        matches!(display::eye(&w, lamp).local, Rule::Inherit),
        "预览确认不改写显式规则"
    );
    Ok(())
}

#[test]
fn dragging_under_a_hidden_group_warns_in_the_band_and_keeps_a_notice() -> anyhow::Result<()> {
    let mut w = World::new();
    let room = Transforms.group(&mut w, None, "客厅")?;
    let lamp = Transforms.group(&mut w, None, "台灯")?;
    let cup = Transforms.group(&mut w, None, "茶杯")?;
    run(
        display::operation(&w, display::Edit::Set(vec![room], Rule::Hide)),
        &mut w,
    )?;
    Trees.select(&mut w, cup)?;
    let mut f = EyeFrame::default();
    let frame = f.settle(&mut w);
    let from = text_center(&frame, "台灯");
    f.paint(
        &mut w,
        vec![
            Event::PointerMoved(from),
            Event::PointerButton {
                pos: from,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    let frame = f.settle(&mut w);
    let to = text_center(&frame, "客厅");
    let moved = f.paint(&mut w, vec![Event::PointerMoved(to)]);
    text_center(
        &moved,
        "1 个分支 · 松手：挂入「客厅」 · 继承后 1 项隐藏、0 项显示",
    );
    assert!(f.outline.action.is_none() && f.outline.drag.active());
    f.paint(
        &mut w,
        vec![
            Event::PointerMoved(to),
            Event::PointerButton {
                pos: to,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    run(f.operation(), &mut w)?;
    assert_eq!(w.get::<Node>(lamp).unwrap().parent, Some(room));
    let page = f.settle(&mut w);
    text_center(&page, "重挂后 1 项因继承隐藏、0 项显示（可看行首眼睛）");
    Ok(())
}

#[test]
fn header_switches_renames_duplicates_and_rebinds_explicitly() -> anyhow::Result<()> {
    let mut w = World::new();
    let _ = Transforms.group(&mut w, None, "桌组")?;
    let cam = camera()?;
    Transforms.attach_camera(&mut w, cam);
    ViewEdit::new(&mut w).remember(cam, 1.)?;
    ViewEdit::new(&mut w).remember(cam, 1.)?;
    let shots = Views::read(&w).shots();
    assert_eq!(shots.len(), 2);
    let first = shots[0].id;
    let second = shots[1].id;
    // 取回第一个机位：它成为“当前在编辑的已取回机位”，复制时只让它跟随副本。
    Transforms.edit_camera(&mut w, CameraEdit::FromEntity(first))?;
    let original = display::current(&w);
    let base = display::list(&w)
        .into_iter()
        .find(|s| s.id == original)
        .expect("默认状态")
        .name;
    let mut f = EyeFrame::default();

    // 两个机位共享当前状态时，树头明确标注影响范围。
    let page = f.settle(&mut w);
    text_center(&page, "影响 2 个机位");

    // “仅此机位”：复制当前状态并切到新副本；原状态保留自己的机位。
    f.click(&mut w, "仅此机位");
    run(f.operation(), &mut w)?;
    let states = display::list(&w);
    assert_eq!(states.len(), 2, "复制出一个新状态");
    let copy = display::current(&w);
    assert_ne!(copy, original, "复制后切到新状态");
    assert!(
        states
            .iter()
            .any(|s| s.id == copy && s.name == format!("{base} 副本"))
    );
    let original_users = states
        .iter()
        .find(|s| s.id == original)
        .expect("原状态")
        .users;
    assert_eq!(
        states.iter().find(|s| s.id == copy).expect("副本").users,
        1,
        "只有已取回的机位跟随副本"
    );
    assert_eq!(original_users, 1, "其他共享机位仍用原状态");

    // 重命名当前状态。
    f.click(&mut w, "重命名");
    f.outline.eyes.rename = Some(String::new());
    let field = egui::Id::new("tree-display-name");
    f.ctx.memory_mut(|m| m.request_focus(field));
    f.paint(&mut w, vec![]);
    f.paint(
        &mut w,
        vec![Event::Ime(egui::ImeEvent::Commit("夜景".into()))],
    );
    assert_eq!(f.outline.eyes.rename.as_deref(), Some("夜景"));
    f.click(&mut w, "确定");
    run(f.operation(), &mut w)?;
    let states = display::list(&w);
    assert!(states.iter().any(|s| s.id == copy && s.name == "夜景"));

    // 切换：下拉里选回原状态。
    let original_info = states.iter().find(|s| s.id == original).expect("原状态");
    assert_eq!(original_info.users, original_users, "复制不影响其他机位");
    let label = if original_info.users > 0 {
        format!("{}（{} 机位）", original_info.name, original_info.users)
    } else {
        original_info.name.clone()
    };
    let original_name = original_info.name.clone();
    f.click(&mut w, "夜景");
    f.click(&mut w, &label);
    run(f.operation(), &mut w)?;
    assert_eq!(display::current(&w), original, "下拉切换状态");

    // 绑定已有相机：把第二个机位明确绑到“夜景”。
    f.click(&mut w, "绑定机位…");
    f.click(&mut w, "机位 1");
    f.click(&mut w, "机位 2");
    f.click(&mut w, &original_name);
    f.click(&mut w, "夜景（1 机位）");
    f.click(&mut w, "确认绑定");
    run(f.operation(), &mut w)?;
    let states = display::list(&w);
    assert_eq!(
        states.iter().find(|s| s.id == copy).expect("夜景").users,
        2,
        "只有选中的机位改绑"
    );
    assert_eq!(
        states
            .iter()
            .find(|s| s.id == original)
            .expect("原状态")
            .users,
        0,
        "原状态的第二个机位被明确改绑"
    );
    let _ = second;

    // 删除当前状态必须明确改绑；原状态的机位全部转到替代状态。
    f.click(&mut w, "删除…");
    let page = f.settle(&mut w);
    text_center(&page, "删除显示状态");
    assert!(
        f.outline.collaboration_busy(),
        "显示状态弹窗期间不接协作写入"
    );
    f.click(&mut w, "确认删除");
    run(f.operation(), &mut w)?;
    let states = display::list(&w);
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].id, copy);
    assert_eq!(states[0].name, "夜景");
    assert_eq!(states[0].users, 2, "原状态的机位全部改绑，不留空引用");
    assert_eq!(display::current(&w), copy);
    f.settle(&mut w);
    assert!(!f.outline.collaboration_busy(), "收尾后不阻塞协作");
    Ok(())
}
