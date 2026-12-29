use super::*;
use crate::hierarchy::Marks;
use crate::transforms::operation::Update;

fn node(w: &mut World, index: usize, parent: Option<Entity>) -> Entity {
    let local = Mat4::from_translation(Vec3::X * index as f32);
    let basis = parent.map_or(Mat4::IDENTITY, |p| w.get::<Node>(p).unwrap().global);
    w.spawn(Node {
        source_index: index,
        parent,
        local,
        global: basis * local,
    })
    .id()
}

fn ok(_: &mut World, _: SceneChange) -> Result<Update> {
    Ok((0, false))
}

#[test]
fn cross_branch_group_keeps_original_slots_identity_and_selection() -> Result<()> {
    let mut w = World::new();
    let left = node(&mut w, 1, None);
    let right = node(&mut w, 2, None);
    let prefix = node(&mut w, 0, None);
    let table = node(&mut w, 3, Some(left));
    let cup = node(&mut w, 4, Some(table));
    let lamp = node(&mut w, 5, Some(right));
    let ids = [lamp, cup, table];
    Trees.mark(&mut w, Marks::Extend(ids.to_vec()))?;
    let selected = Trees.selection_snapshot(&w);
    let mut calls = 0;
    let new = group(&w, &ids, "组合")
        .execute(&Transforms, &mut w, &mut |w, change| {
            calls += 1;
            let SceneChange::Inserted(id) = change else {
                panic!("不能重新上传原对象")
            };
            assert_eq!(Trees.get(w).nodes[&id].children, [table, lamp]);
            Ok((0, false))
        })?
        .created
        .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(Trees.get(&mut w).roots, [prefix, new, left, right]);
    for old in [left, right] {
        assert!(Trees.get(&mut w).nodes[&old].children.is_empty());
    }
    assert_eq!(w.get::<Node>(new).unwrap().global.w_axis.x, 5.5);
    assert_eq!(w.get::<Node>(cup).unwrap().parent, Some(table));
    assert_eq!(w.get::<Node>(lamp).unwrap().source_index, 5);
    Trees.select(&mut w, new)?;
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(Trees.selection_snapshot(&w), selected);
    assert_eq!(Trees.get(&mut w).roots, [prefix, left, right]);
    assert_eq!(w.get::<Node>(lamp).unwrap().parent, Some(right));
    Transforms.replay_with(&mut w, true, ok)?;
    assert_eq!(Trees.selected(&w), Some(new));
    assert_eq!(Trees.get(&mut w).nodes[&new].children, [table, lamp]);
    Ok(())
}

#[test]
fn same_parent_removes_sources_before_inserting_and_noop_has_no_history() -> Result<()> {
    let mut w = World::new();
    let p = node(&mut w, 1, None);
    let [a, b, c, d] = [2, 3, 4, 5].map(|i| node(&mut w, i, Some(p)));
    // 奇异父级不妨碍同级排序，不应再算局部矩阵。
    w.get_mut::<Node>(p).unwrap().global = Mat4::ZERO;
    let order = |w: &mut World| Trees.get(w).nodes[&p].children.clone();
    relocate(&w, &[c, b], DropAt::After(a))
        .run(&Transforms, &mut w, &mut |_, _| panic!("没有变化不应发布"))?;
    assert!(Transforms.replay_with(&mut w, false, ok).is_err());
    relocate(&w, &[d, b], DropAt::Before(c)).run(&Transforms, &mut w, &mut ok)?;
    assert_eq!(order(&mut w), [a, b, d, c]);
    relocate(&w, &[a, d], DropAt::After(c)).run(&Transforms, &mut w, &mut ok)?;
    assert_eq!(order(&mut w), [b, c, a, d]);
    for expected in [[a, b, d, c], [a, b, c, d]] {
        Transforms.replay_with(&mut w, false, ok)?;
        assert_eq!(order(&mut w), expected);
    }
    Ok(())
}

#[test]
fn stale_invalid_and_rejected_edits_leave_no_group_or_history() -> Result<()> {
    let mut w = World::new();
    let a = node(&mut w, 1, None);
    let b = node(&mut w, 2, None);
    let c = node(&mut w, 3, Some(a));
    let stale = group(&w, &[a, b], "旧选区");
    Trees.select(&mut w, a)?;
    // Bevy 0.20 按需创建历史、树等资源实体。检查完整的场景身份，连停放项也不能漏。
    let scene = |w: &World| {
        w.iter_entities()
            .filter(|e| e.contains::<Node>() || e.contains::<Parked>())
            .map(|e| e.id())
            .collect::<HashSet<_>>()
    };
    let original = scene(&w);
    for op in [
        stale,
        group(&w, &[a, b], "  "),
        group(&w, &[a, a], "重复"),
        relocate(&w, &[a, b], DropAt::Inside(c)),
    ] {
        assert!(
            op.run(&Transforms, &mut w, &mut |_, _| panic!("非法结构不应发布"))
                .is_err()
        );
    }
    // 回滚会使旧结构版本失效。旧请求必须在预检被拒；测试下一种发布失败时要重新发起。
    let pre_rollback = relocate(&w, &[a], DropAt::Inside(b));
    for create in [true, false] {
        let op = if create {
            group(&w, &[a, b], "组合")
        } else {
            relocate(&w, &[a], DropAt::Inside(b))
        };
        let mut calls = 0;
        let error = op
            .run(&Transforms, &mut w, &mut |_, _| {
                calls += 1;
                anyhow::bail!("模拟同步失败")
            })
            .unwrap_err();
        assert_eq!(calls, 1, "{error:#}");
        assert!(pre_rollback.validate(&Transforms, &w).is_err());
        assert_eq!(scene(&w), original);
        assert_eq!(Trees.selected(&w), Some(a));
        assert_eq!(Trees.get(&mut w).roots, [a, b]);
        assert_eq!(Trees.get(&mut w).nodes[&a].children, [c]);
        assert!(Transforms.replay_with(&mut w, false, ok).is_err());
    }
    Ok(())
}

#[test]
fn rejected_history_never_advances_or_steals_selection() -> Result<()> {
    let mut w = World::new();
    let a = node(&mut w, 1, None);
    let b = node(&mut w, 2, None);
    let c = node(&mut w, 3, None);
    Trees.mark(&mut w, Marks::Extend(vec![a, b]))?;
    let new = group(&w, &[a, b], "组合")
        .execute(&Transforms, &mut w, &mut ok)?
        .created
        .unwrap();
    for redo in [false, true] {
        Trees.select(&mut w, c)?;
        let mut calls = 0;
        let result = Transforms.replay_with(&mut w, redo, |_, _| -> Result<()> {
            calls += 1;
            anyhow::bail!("渲染拒绝")
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
        assert_eq!(Trees.selected(&w), Some(c));
        assert_eq!(w.get::<Parked>(new).is_some(), redo);
        assert_eq!(w.get::<Node>(a).unwrap().parent, (!redo).then_some(new));
        Transforms.replay_with(&mut w, redo, ok)?;
        assert_eq!(w.get::<Node>(b).unwrap().parent, redo.then_some(new));
    }
    assert_eq!(Trees.selected(&w), Some(new));
    Ok(())
}

#[test]
fn explicit_single_reparent_appends_without_inheriting_old_rank_or_stealing_selection() -> Result<()>
{
    use crate::transforms::modifiers::TransformModifier;
    let mut w = World::new();
    let left = node(&mut w, 10, None);
    let right = node(&mut w, 20, None);
    let [a, b] = [1, 2].map(|i| node(&mut w, i, Some(left)));
    let [c, d] = [3, 4].map(|i| node(&mut w, i, Some(right)));
    for (id, target) in [(b, a), (d, c)] {
        relocate(&w, &[id], DropAt::Before(target)).run(&Transforms, &mut w, &mut ok)?;
    }
    let original = w.get::<Node>(b).unwrap().global;
    Trees.select(&mut w, a)?;
    Transforms.reparent(&mut w, b, Some(right))?;
    assert_eq!(Trees.get(&mut w).nodes[&right].children, [d, c, b]);
    assert_eq!(w.get::<Node>(b).unwrap().global, original);
    assert!(w.get::<TransformModifier>(b).is_none());
    Trees.select(&mut w, c)?;
    Transforms.undo(&mut w)?;
    assert_eq!(Trees.selected(&w), Some(c));
    assert_eq!(Trees.get(&mut w).nodes[&left].children, [b, a]);
    Transforms.redo(&mut w)?;
    assert_eq!(Trees.get(&mut w).nodes[&right].children, [d, c, b]);
    assert_eq!(Trees.selected(&w), Some(c));
    Ok(())
}
