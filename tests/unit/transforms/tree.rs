// 跨操作回归与原子删除测试共用世界夹具。
use super::*;
use crate::hierarchy::Trees;
use bevy_ecs::entity_disabling::Disabled;
#[test]
fn chinese_subtree_history_and_rollback() -> Result<()> {
    let mut w = World::new();
    let root = Transforms.group(&mut w, None, "一楼")?;
    let child = Transforms.group(&mut w, Some(root), " 书房 ")?;
    Transforms.rename(&mut w, child, "书房 · 吊灯")?;
    assert_eq!(&*Trees.get(&mut w).nodes[&child].name, "书房 · 吊灯");
    assert!(Transforms.rename(&mut w, child, " ").is_err());
    assert!(
        Transforms
            .delete_branch::<()>(&mut w, root, |_, _| anyhow::bail!("渲染拒绝"))
            .is_err()
    );
    assert_eq!(Trees.get(&mut w).nodes[&root].children, [child]);
    Transforms.delete_branch(&mut w, root, |_, _| Ok(()))?;
    assert!(Trees.get(&mut w).nodes.is_empty());
    // 撤销删除后直接再删，切断旧重做分支时不得释放刚停放的节点。
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    Transforms.delete_branch(&mut w, root, |_, _| Ok(()))?;
    for redo in [false, true, false, false] {
        Transforms.replay_with(&mut w, redo, |_, _| Ok(()))?;
    }
    assert_eq!(&*Trees.get(&mut w).nodes[&child].name, "书房");
    assert_eq!(w.get::<Node>(child).unwrap().parent, Some(root));
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    Transforms.rename(&mut w, root, "起居室")?;
    assert!(w.get_entity(child).is_err());
    Ok(())
}

fn spawn(w: &mut World, parent: Option<Entity>) -> Entity {
    let global = parent.map_or(Mat4::IDENTITY, |p| w.get::<Node>(p).unwrap().global);
    w.spawn(Node {
        source_index: 0,
        parent,
        local: Mat4::IDENTITY,
        global,
    })
    .id()
}

fn ok(_: &mut World, _: SceneChange) -> Result<()> {
    Ok(())
}

fn reject(_: &mut World, _: SceneChange) -> Result<()> {
    anyhow::bail!("模拟同步失败")
}

#[test]
fn batch_delete_merges_duplicates_and_nested_roots_into_one_transaction() -> Result<()> {
    let mut w = World::new();
    let a = spawn(&mut w, None);
    let b = spawn(&mut w, Some(a));
    let c = spawn(&mut w, Some(b));
    let d = spawn(&mut w, Some(a));
    let e = spawn(&mut w, None);
    let keep = spawn(&mut w, None);
    let mut published = Vec::new();
    Transforms.delete_branches(&mut w, &[c, a, b, a, e, d], |_, change| {
        match change {
            SceneChange::Branch(ids, present) => {
                assert!(!present);
                published.push(
                    ids.iter()
                        .copied()
                        .collect::<std::collections::HashSet<_>>(),
                );
            }
            _ => anyhow::bail!("整批删除只发布一次分支变更"),
        }
        Ok(())
    })?;
    // 重复根与嵌套根（c、b、d）只并入一次，整批只发布一次。
    assert_eq!(published.len(), 1);
    assert_eq!(
        published[0],
        [a, b, c, d, e]
            .into_iter()
            .collect::<std::collections::HashSet<_>>()
    );
    for id in [a, b, c, d, e] {
        assert!(w.get::<Node>(id).is_none());
        assert!(w.get::<Parked>(id).is_some());
        assert!(w.get::<Disabled>(id).is_some());
    }
    assert!(w.get::<Node>(keep).is_some());
    assert_eq!(Trees.get(&mut w).nodes.len(), 1);
    // 一步撤销恢复整批，一步重做再次删除整批。
    Transforms.replay_with(&mut w, false, ok)?;
    for id in [a, b, c, d, e] {
        assert!(w.get::<Node>(id).is_some() && w.get::<Parked>(id).is_none());
    }
    assert_eq!(w.get::<Node>(c).unwrap().parent, Some(b));
    assert_eq!(Trees.get(&mut w).nodes.len(), 6);
    Transforms.replay_with(&mut w, true, ok)?;
    for id in [a, b, c, d, e] {
        assert!(w.get::<Node>(id).is_none());
    }
    // 重做栈已空：整批只占一步。
    assert!(Transforms.replay_with(&mut w, true, ok).is_err());
    Ok(())
}

#[test]
fn frozen_deletion_rejects_other_world_selection_and_structure_changes() -> Result<()> {
    use crate::hierarchy::Marks;
    let mut w = World::new();
    let desk = spawn(&mut w, None);
    let cup = spawn(&mut w, Some(desk));
    let pot = spawn(&mut w, Some(desk));
    let lamp = spawn(&mut w, None);
    let other = spawn(&mut w, None);
    Trees.mark(&mut w, Marks::Extend(vec![desk, cup, lamp]))?;
    let prepare = |w: &mut World| Transforms.prepare_deletion(w, &[cup, lamp, desk, cup]);
    let plan = prepare(&mut w)?;
    assert_eq!(plan.roots(), [lamp, desk]);
    assert_eq!(plan.affected().len(), 4);
    assert!(plan.affected().contains(&pot));
    assert!(plan.validate(&World::new()).is_err());
    // 改选后主项仍是桌子；只比主项会误删台灯。即使改回原选集也须重新确认。
    Trees.mark(&mut w, Marks::Toggle(lamp))?;
    Trees.mark(&mut w, Marks::Toggle(lamp))?;
    assert_eq!(Trees.selected(&w), Some(desk));
    assert!(Transforms.commit_deletion(&mut w, plan, ok).is_err());
    let plan = prepare(&mut w)?;
    Transforms.reparent(&mut w, other, Some(desk))?;
    assert!(Transforms.commit_deletion(&mut w, plan, ok).is_err());
    for id in [desk, cup, pot, lamp, other] {
        assert!(w.get::<Node>(id).is_some());
    }
    Transforms.replay_with(&mut w, false, ok)?;
    assert!(w.get::<Node>(other).unwrap().parent.is_none());
    assert!(Transforms.replay_with(&mut w, false, ok).is_err());
    Ok(())
}

/// 随机父子重叠 + 多次跨层操作，验证不同种类历史之间的顺序和实体所有权。
#[test]
fn interleaved_group_drag_delete_round_trip_with_overlapping_roots() -> Result<()> {
    use crate::{
        hierarchy::Marks,
        transforms::organize::{DropAt, group, relocate},
    };
    fn layout(w: &mut World) -> Vec<(Entity, Option<Entity>)> {
        let tree = Trees.get(w);
        let rows: Vec<_> = tree
            .preorder()
            .map(|id| (id, tree.nodes[&id].parent))
            .collect();
        assert_eq!(rows.len(), tree.nodes.len(), "不能出现孤立环");
        assert_eq!(
            rows.iter()
                .map(|r| r.0)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            rows.len()
        );
        rows
    }
    let mut state = 137_u32;
    let mut sample = |n| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 8) as usize % n
    };
    for _ in 0..20 {
        let mut w = World::new();
        let target = spawn(&mut w, None);
        let mut rows = vec![spawn(&mut w, None), spawn(&mut w, None)];
        for j in 2..64 {
            let p = rows[sample(j)];
            let id = spawn(&mut w, Some(p));
            let basis = w.get::<Node>(p).unwrap().global;
            let mut n = w.get_mut::<Node>(id).unwrap();
            n.local = Mat4::from_rotation_z(0.31)
                * Mat4::from_scale(glam::Vec3::new(-1.05, 0.98, 1.))
                * Mat4::from_translation(glam::Vec3::X);
            n.global = basis * n.local;
            rows.push(id);
        }
        let mut ids = vec![rows[4], rows[2], rows[0]];
        ids.extend((0..12).map(|_| rows[sample(rows.len())]));
        Trees.mark(&mut w, Marks::Extend(ids.clone()))?;
        let positions: Vec<_> = rows
            .iter()
            .map(|&id| w.get::<Node>(id).unwrap().global)
            .collect();
        let before = layout(&mut w);
        let selected = Trees.selection_snapshot(&w);
        let created = group(&w, &ids, "新组")
            .execute(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?
            .created
            .unwrap();
        let grouped = layout(&mut w);
        assert_eq!(grouped.len(), before.len() + 1);
        relocate(&w, &[created], DropAt::Inside(target)).run(
            &Transforms,
            &mut w,
            &mut |_, _| Ok((0, false)),
        )?;
        let moved = layout(&mut w);
        assert_eq!(Trees.get(&mut w).nodes[&target].children, [created]);
        for (&id, expected) in rows.iter().zip(&positions) {
            assert_eq!(w.get::<Node>(id).unwrap().global, *expected);
        }
        Trees.select(&mut w, created)?;
        let deletion = Transforms.prepare_deletion(&mut w, &[created])?;
        Transforms.commit_deletion(&mut w, deletion, ok)?;
        let deleted = layout(&mut w);
        assert!(w.get::<Node>(created).is_none());
        for (redo, expected) in [
            (false, &moved),
            (false, &grouped),
            (false, &before),
            (true, &grouped),
            (true, &moved),
            (true, &deleted),
            (false, &moved),
            (false, &grouped),
            (false, &before),
        ] {
            Transforms.replay_with(&mut w, redo, ok)?;
            assert_eq!(&layout(&mut w), expected);
        }
        assert_eq!(Trees.selection_snapshot(&w), selected);
        // 切断整条重做链，仅释放曾创建的新组，不能释放原始孩子。
        Transforms.rename(&mut w, target, "改走另一条历史")?;
        assert!(w.get_entity(created).is_err());
        assert_eq!(layout(&mut w), before);
    }
    Ok(())
}

#[test]
fn selected_branches_follow_the_new_level_through_history() -> Result<()> {
    use crate::{
        hierarchy::{Marks, SelectionMode},
        transforms::organize::{DropAt, relocate},
    };
    let mut w = World::new();
    let from = spawn(&mut w, None);
    let to = spawn(&mut w, None);
    let a = spawn(&mut w, Some(from));
    let b = spawn(&mut w, Some(from));
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, b)?;
    Trees.mark(&mut w, Marks::Toggle(a))?;
    let selected = Trees.selection_snapshot(&w);
    relocate(&w, &[a, b], DropAt::Inside(to))
        .run(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?;
    for (replay, expected) in [(None, to), (Some(false), from), (Some(true), to)] {
        if let Some(redo) = replay {
            Transforms.replay_with(&mut w, redo, ok)?;
        }
        Trees.sync_scope(&mut w);
        assert_eq!(Trees.scope(&w), [expected]);
        assert_eq!(Trees.selection_snapshot(&w), selected);
    }
    Ok(())
}

#[test]
fn grouping_uses_deepest_common_parent_and_survives_recomputed_world_poses() -> Result<()> {
    use crate::transforms::organize::group;
    use glam::Vec3;
    for same_parent in [true, false] {
        let mut w = World::new();
        let root = spawn(&mut w, None);
        let common = spawn(&mut w, Some(root));
        let first = spawn(&mut w, Some(common));
        let second = spawn(&mut w, Some(common));
        let a = spawn(&mut w, Some(first));
        let b = spawn(&mut w, Some(if same_parent { first } else { second }));
        let expected = if same_parent { first } else { common };
        let basis = Mat4::from_rotation_y(0.41) * Mat4::from_scale(Vec3::new(-2.3, 1., 0.67));
        for (id, change) in [(common, basis), (a, Mat4::from_translation(Vec3::X * 2.71))] {
            Transforms.world_batch(&mut w, &[id], change, |_, _| Ok(()))?;
        }
        let original = w.get::<Node>(a).unwrap().global;
        let created = group(&w, &[b, a], "深层组合")
            .execute(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?
            .created
            .unwrap();
        let n = w.get::<Node>(created).unwrap();
        assert_eq!(n.parent, Some(expected));
        assert_eq!(n.global.x_axis, basis.x_axis);
        assert_eq!(Trees.get(&mut w).nodes[&created].children, [a, b]);
        // 变换再撤销会按父级 × 局部重新传播到子项，浮点舍入不应把合法历史卡死。
        Transforms.world_batch(
            &mut w,
            &[common],
            Mat4::from_translation(Vec3::Y),
            |_, _| Ok(()),
        )?;
        Transforms.replay_with(&mut w, false, ok)?;
        Transforms.replay_with(&mut w, false, ok)?;
        assert_eq!(w.get::<Node>(a).unwrap().parent, Some(first));
        assert!(w.get::<Node>(a).unwrap().global.abs_diff_eq(original, 1e-5));
        Transforms.replay_with(&mut w, true, ok)?;
        assert_eq!(w.get::<Node>(a).unwrap().parent, Some(created));
    }
    Ok(())
}

#[test]
fn deletion_undo_restores_the_original_hierarchical_selection() -> Result<()> {
    use crate::hierarchy::{Marks, SelectionMode};
    let mut w = World::new();
    let parent = spawn(&mut w, None);
    let a = spawn(&mut w, Some(parent));
    let b = spawn(&mut w, Some(parent));
    let spare = spawn(&mut w, None);
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    Trees.select(&mut w, b)?;
    Trees.mark(&mut w, Marks::Toggle(a))?;
    let plan = Transforms.prepare_deletion(&mut w, &[b, a])?;
    Transforms.commit_deletion(&mut w, plan, ok)?;
    Trees.sync_scope(&mut w);
    assert_eq!(Trees.selected(&w), None);
    Trees.select(&mut w, spare)?;
    Transforms.replay_with(&mut w, false, ok)?;
    Trees.sync_scope(&mut w);
    assert_eq!(Trees.selected(&w), Some(b));
    assert_eq!(Trees.scope(&w), [parent]);
    assert_eq!(
        Trees.members(&w).collect::<std::collections::HashSet<_>>(),
        [a, b].into()
    );
    Transforms.replay_with(&mut w, true, ok)?;
    assert_eq!(Trees.members(&w).count(), 0);
    Ok(())
}

#[test]
fn batch_delete_prechecks_empty_and_stale_roots_atomically() -> Result<()> {
    let mut w = World::new();
    let a = spawn(&mut w, None);
    let b = spawn(&mut w, Some(a));
    // 空选集拒绝，且不写历史。
    assert!(Transforms.delete_branches(&mut w, &[], ok).is_err());
    assert!(Transforms.replay_with(&mut w, false, ok).is_err());
    // 失效根让整批拒绝，另一个仍然活动的根不会被先删掉。
    let stale = spawn(&mut w, None);
    w.despawn(stale);
    assert!(Transforms.delete_branches(&mut w, &[a, stale], ok).is_err());
    assert!(w.get::<Node>(a).is_some() && w.get::<Node>(b).is_some());
    assert!(Transforms.replay_with(&mut w, false, ok).is_err());
    Ok(())
}

#[test]
fn batch_delete_rejects_active_camera_and_drag_in_progress() -> Result<()> {
    let mut w = World::new();
    let group = spawn(&mut w, None);
    let leaf = spawn(&mut w, Some(group));
    let orbit = crate::camera::Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.).with_pose(
        glam::Vec3::ZERO,
        glam::Quat::IDENTITY,
        2.,
    )?;
    Transforms.attach_camera(&mut w, orbit);
    let camera = super::super::active_camera(&w).unwrap();
    Transforms.reparent(&mut w, camera, Some(leaf))?;
    // 活动相机只是批内后代也拒绝整批，且不留下删除记录。
    assert!(Transforms.delete_branches(&mut w, &[group], ok).is_err());
    assert!(Transforms.delete_branches(&mut w, &[camera], ok).is_err());
    assert!(w.get::<Node>(group).is_some() && w.get::<Node>(leaf).is_some());
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(w.get::<Node>(camera).unwrap().parent, None);
    // 拖动中拒绝，结束后同一批可删。
    let other = spawn(&mut w, None);
    let other_child = spawn(&mut w, Some(other));
    Transforms.begin(&mut w, other)?;
    assert!(Transforms.delete_branches(&mut w, &[other], ok).is_err());
    Transforms.commit(&mut w)?;
    assert!(w.get::<Node>(other).is_some() && w.get::<Node>(other_child).is_some());
    Transforms.delete_branches(&mut w, &[other], ok)?;
    assert!(w.get::<Node>(other).is_none() && w.get::<Node>(other_child).is_none());
    Ok(())
}

#[test]
fn batch_delete_rolls_back_sync_failure_and_keeps_redo_branch() -> Result<()> {
    let mut w = World::new();
    let a = spawn(&mut w, None);
    let b = spawn(&mut w, Some(a));
    let c = spawn(&mut w, None);
    Transforms.delete_branches(&mut w, &[a, c], ok)?;
    Transforms.replay_with(&mut w, false, ok)?;
    // 同步失败：整批恢复为活动节点，不写历史，也不截断已有的重做分支。
    assert!(Transforms.delete_branches(&mut w, &[a, c], reject).is_err());
    for id in [a, b, c] {
        assert!(w.get::<Node>(id).is_some() && w.get::<Parked>(id).is_none());
    }
    assert_eq!(Trees.get(&mut w).nodes.len(), 3);
    Transforms.replay_with(&mut w, true, ok)?;
    for id in [a, b, c] {
        assert!(w.get::<Node>(id).is_none() && w.get::<Parked>(id).is_some());
    }
    Ok(())
}

#[test]
fn batch_restore_rejects_a_node_taken_over_by_another_system() -> Result<()> {
    let mut w = World::new();
    let a = spawn(&mut w, None);
    let b = spawn(&mut w, Some(a));
    Transforms.delete_branches(&mut w, &[a], ok)?;
    // 外部系统接管其中一个节点：整批撤销必须拒绝，不能只恢复一半。
    let (Parked(node), _) = w.entity_mut(b).take::<(Parked, Disabled)>().unwrap();
    w.entity_mut(b).insert(node);
    assert!(Transforms.replay_with(&mut w, false, ok).is_err());
    assert!(w.get::<Node>(a).is_none() && w.get::<Parked>(a).is_some());
    assert!(w.get::<Node>(b).is_some());
    Ok(())
}

#[test]
fn batch_delete_detaches_all_clip_filters_in_the_same_transaction() -> Result<()> {
    use crate::clipping::{ClipVolume, Filter};
    use crate::scene::Geometry;
    use crate::transforms::clips::{Clip, clip};
    let mut w = World::new();
    let a = spawn(&mut w, None);
    let b = spawn(&mut w, None);
    let keep = spawn(&mut w, None);
    // 过滤引用要求目标仍是几何实例；批外的 keep 也要能被校验。
    for id in [a, b, keep] {
        w.entity_mut(id).insert(Geometry(Default::default()));
    }
    let config = Clip {
        shape: ClipVolume::behind(5.),
        filter: Arc::new(Filter {
            include: Some([a, b].into_iter().collect()),
            exclude: [keep].into_iter().collect(),
        }),
        enabled: true,
    };
    let (frame, ()) = Transforms.create_clip(&mut w, "框", Mat4::IDENTITY, config, ok)?;
    let before = clip(&w, frame).unwrap().clone();
    // 同步失败：过滤与节点一起回滚。
    assert!(Transforms.delete_branches(&mut w, &[a, b], reject).is_err());
    assert_eq!(clip(&w, frame), Some(&before));
    assert!(w.get::<Node>(a).is_some() && w.get::<Node>(b).is_some());
    // 成功：一次事务把批内全部引用解绑，批外引用保持。
    Transforms.delete_branches(&mut w, &[a, b], ok)?;
    let after = clip(&w, frame).unwrap();
    assert_eq!(
        after.filter.include,
        Some(std::collections::HashSet::<Entity>::new())
    );
    assert_eq!(
        after.filter.exclude,
        [keep].into_iter().collect::<std::collections::HashSet<_>>()
    );
    // 一步撤销恢复整批过滤。
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(clip(&w, frame), Some(&before));
    assert!(w.get::<Node>(a).is_some() && w.get::<Node>(b).is_some());
    Ok(())
}
