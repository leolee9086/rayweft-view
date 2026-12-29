//! 走实体树真正的按下、越阈值、悬停、松手输入帧，不直接给 Outline 塞 Operation。
use super::*;

impl Frame {
    pub(super) fn press_row(&mut self, w: &mut World, label: &str) -> egui::FullOutput {
        self.paint(w, vec![]);
        let frame = self.paint(w, vec![]);
        let pos = text_center(&frame, label);
        self.pointer(w, pos, true);
        frame
    }

    pub(super) fn pointer(&mut self, w: &mut World, pos: Pos2, pressed: bool) {
        self.paint(
            w,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        assert!(
            self.clicked.is_none() && self.outline.marks.is_none(),
            "拖动不应变成行点击"
        );
    }

    fn drop_at(&mut self, w: &mut World, pos: Pos2, feedback: &str) {
        let moved = self.paint(w, vec![Event::PointerMoved(pos)]);
        text_center(&moved, feedback);
        assert!(self.outline.action.is_none() && self.outline.drag.active());
        self.pointer(w, pos, false);
        assert!(!self.outline.drag.active());
    }

    fn commit_drop(&mut self, w: &mut World) -> anyhow::Result<()> {
        let Some(Action::Operation(op)) = self.outline.action.take() else {
            panic!("合法落点没有生成请求：{:?}", self.outline.error);
        };
        op.run(&Transforms, w, &mut |_, _| Ok((1, false)))?;
        self.paint(w, vec![]);
        assert!(self.outline.action.is_none(), "松手只能提交一次");
        Ok(())
    }
}

#[test]
fn dragging_a_selected_row_moves_all_roots_even_when_collapsed() -> anyhow::Result<()> {
    let mut w = World::new();
    let desk = Transforms.group(&mut w, None, "桌组")?;
    let cup = Transforms.group(&mut w, Some(desk), "杯")?;
    let lamp = Transforms.group(&mut w, None, "灯")?;
    let room = Transforms.group(&mut w, None, "客厅")?;
    Trees.mark(&mut w, Marks::Extend(vec![lamp, cup, desk]))?;
    let mut f = Frame::default();
    f.outline.collapsed.insert(desk);
    // 刻意不刷新勾选缓存，冻结时只看文档，桌组和杯只计一次。
    let frame = f.press_row(&mut w, "桌组");
    f.drop_at(
        &mut w,
        text_center(&frame, "客厅"),
        "2 个分支 · 松手：挂入「客厅」",
    );
    assert_eq!(Trees.selected(&w), Some(lamp));
    f.commit_drop(&mut w)?;
    assert_eq!(Trees.get(&mut w).nodes[&room].children, [desk, lamp]);
    assert_eq!(w.get::<Node>(cup).unwrap().parent, Some(desk));
    assert_eq!(
        Trees.members(&w).collect::<HashSet<_>>(),
        [lamp, desk, cup].into()
    );
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert_eq!(Trees.get(&mut w).roots, [desk, lamp, room]);
    Ok(())
}

#[test]
fn unselected_row_moves_alone_at_both_edges_and_root_band() -> anyhow::Result<()> {
    for (dy, relation) in [(-14., "之前"), (14., "之后")] {
        let mut w = World::new();
        let a = Transforms.group(&mut w, None, "甲柜")?;
        let b = Transforms.group(&mut w, None, "乙桌")?;
        let c = Transforms.group(&mut w, None, "丙椅")?;
        let d = Transforms.group(&mut w, Some(a), "抽屉")?;
        Trees.mark(&mut w, Marks::Extend(vec![a, b]))?;
        let mut f = Frame::default();
        f.editor.sync_selection(&w);
        let frame = f.press_row(&mut w, "丙椅");
        let to = text_center(&frame, "甲柜") + egui::vec2(0., dy);
        f.drop_at(
            &mut w,
            to,
            &format!("1 个分支 · 松手：插到「甲柜」{relation}"),
        );
        f.commit_drop(&mut w)?;
        let expected = if dy < 0. { [c, a, b] } else { [a, c, b] };
        assert_eq!(Trees.get(&mut w).roots, expected);
        let frame = f.press_row(&mut w, "抽屉");
        let band = text_center(&frame, "拖动行：上/下缘插位 · 中央挂入 · 此处移到根层");
        f.drop_at(&mut w, band, "1 个分支 · 松手：移到根层");
        f.commit_drop(&mut w)?;
        assert_eq!(Trees.get(&mut w).roots, [expected[0], expected[1], b, d]);
        assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b].into());
    }
    Ok(())
}

#[test]
fn abort_after_press_or_hover_never_retargets_selection() -> anyhow::Result<()> {
    for change in ["改选", "改树", "按下就改选", "取消", "离窗"] {
        let mut w = World::new();
        let a = Transforms.group(&mut w, None, "甲")?;
        let b = Transforms.group(&mut w, None, "乙")?;
        let c = Transforms.group(&mut w, None, "丙")?;
        Trees.mark(&mut w, Marks::Extend(vec![a, b]))?;
        let mut f = Frame::default();
        let frame = f.press_row(&mut w, "甲");
        let mut to = text_center(&frame, "丙");
        if change == "按下就改选" {
            Trees.select(&mut w, a)?;
        }
        f.paint(&mut w, vec![Event::PointerMoved(to)]);
        assert_eq!(f.outline.drag.active(), change != "按下就改选", "{change}");
        match change {
            "改选" => Trees.select(&mut w, b)?,
            "改树" => {
                Transforms.group(&mut w, None, "额外项")?;
            }
            "取消" => {
                f.paint(&mut w, vec![key(Key::Escape, Modifiers::NONE, false)]);
            }
            "离窗" => to = egui::pos2(-20., -20.),
            _ => {}
        }
        f.pointer(&mut w, to, false);
        assert!(
            f.outline.action.is_none() && !f.outline.drag.active(),
            "{change}"
        );
        assert!(Trees.get(&mut w).nodes[&c].children.is_empty());
    }
    Ok(())
}

#[test]
fn reject_descendants_singular_parent_and_filtered_edges_but_accept_explicit_parent()
-> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "柜甲")?;
    Transforms.group(&mut w, Some(a), "抽屉")?;
    let target = Transforms.group(&mut w, None, "柜乙")?;
    let bad = Transforms.group(&mut w, None, "零缩放")?;
    w.get_mut::<Node>(bad).unwrap().global = Mat4::from_scale(glam::Vec3::new(0., 1., 1.));
    let mut f = Frame::default();
    for (label, reason) in [
        ("抽屉", "不能放到自身或同选的分支里"),
        ("零缩放", "新父级的变换无法求逆，不能保留原世界位置"),
    ] {
        let frame = f.press_row(&mut w, "柜甲");
        f.drop_at(
            &mut w,
            text_center(&frame, label),
            &format!("1 个分支 · {reason}"),
        );
        assert!(f.outline.action.is_none());
    }
    f.outline.filter = "柜".into();
    f.outline.invalidate();
    let frame = f.press_row(&mut w, "柜甲");
    let to = text_center(&frame, "柜乙");
    f.drop_at(
        &mut w,
        to + egui::vec2(0., -14.),
        "1 个分支 · 搜索过滤中看不到同级顺序，请放到行中央挂入或移到根层",
    );
    assert!(f.outline.action.is_none());
    f.press_row(&mut w, "柜甲");
    f.drop_at(&mut w, to, "1 个分支 · 松手：挂入「柜乙」");
    f.commit_drop(&mut w)?;
    assert_eq!(Trees.get(&mut w).nodes[&target].children, [a]);
    Ok(())
}

/// 记录交互开销而非限定机器跑分：建树与第一次命中不进入稳态悬停统计。
#[test]
#[ignore = "万级树拖放计时；release 下以 --ignored --nocapture 运行"]
fn drag_large_forest() -> anyhow::Result<()> {
    use rayweft_view::transforms::organize::{DropAt, relocate};
    use std::time::Instant;
    for count in [10_000, 100_000] {
        let mut w = World::new();
        let dest = Transforms.group(&mut w, None, "接收组")?;
        let source = Transforms.group(&mut w, None, "来源组")?;
        let mut ids = Vec::new();
        for index in 0..count {
            let id = w
                .spawn(Node {
                    source_index: index,
                    parent: Some(source),
                    local: Mat4::IDENTITY,
                    global: Mat4::IDENTITY,
                })
                .id();
            if index % (count / 100) == 0 {
                ids.push(id);
            }
        }
        Trees.mark(&mut w, Marks::Extend(ids.clone()))?;
        let mut f = Frame::default();
        f.editor.sync_selection(&w);
        let frame = f.press_row(&mut w, "节点 0");
        let to = text_center(&frame, "接收组");
        f.paint(&mut w, vec![Event::PointerMoved(to)]);
        assert_eq!(f.outline.drag.count(), 100);
        let mut hover = Vec::new();
        for i in 0..100 {
            let start = Instant::now();
            f.paint(
                &mut w,
                vec![Event::PointerMoved(to + egui::vec2((i % 3) as f32, 0.))],
            );
            hover.push(start.elapsed());
        }
        f.paint(&mut w, vec![key(Key::Escape, Modifiers::NONE, false)]);
        f.pointer(&mut w, to, false);
        hover.sort();
        let mut commit = Vec::new();
        for _ in 0..20 {
            Trees.get(&mut w);
            let start = Instant::now();
            relocate(&w, &ids, DropAt::Inside(dest))
                .run(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?;
            commit.push(start.elapsed());
            Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
        }
        commit.sort();
        eprintln!(
            "{count}: hover P50={:?} P95={:?}; move 100 P50={:?} P95={:?}",
            hover[49], hover[94], commit[9], commit[18]
        );
    }
    Ok(())
}

/// 与 `drag_large_forest` 同一场景，只多看一步：提交后立刻读取一次树。
/// 原基准只计事务本身；这里用来确认事务之后的树失效不会又把十万节点全量重建。
#[test]
#[ignore = "万级树拖放计时；release 下以 --ignored --nocapture 运行"]
fn drag_large_forest_with_following_read() -> anyhow::Result<()> {
    use rayweft_view::transforms::organize::{DropAt, relocate};
    use std::time::Instant;
    for count in [10_000, 100_000] {
        let mut w = World::new();
        let dest = Transforms.group(&mut w, None, "接收组")?;
        let source = Transforms.group(&mut w, None, "来源组")?;
        let mut ids = Vec::new();
        for index in 0..count {
            let id = w
                .spawn(Node {
                    source_index: index,
                    parent: Some(source),
                    local: Mat4::IDENTITY,
                    global: Mat4::IDENTITY,
                })
                .id();
            if index % (count / 100) == 0 {
                ids.push(id);
            }
        }
        Trees.mark(&mut w, Marks::Extend(ids.clone()))?;
        let mut commit = Vec::new();
        let mut read = Vec::new();
        for _ in 0..20 {
            let _ = Trees.get(&mut w);
            let start = Instant::now();
            relocate(&w, &ids, DropAt::Inside(dest))
                .run(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?;
            let done = start.elapsed();
            let _ = Trees.get(&mut w);
            read.push(start.elapsed());
            commit.push(done);
            Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
        }
        commit.sort();
        read.sort();
        eprintln!(
            "{count}: move 100 P50={:?} P95={:?}; 提交加随后读取 P50={:?} P95={:?}",
            commit[9], commit[18], read[9], read[18]
        );
    }
    Ok(())
}
