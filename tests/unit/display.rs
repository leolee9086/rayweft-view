use super::*;
use crate::{
    camera::{Orbit, ViewEdit, Views},
    clipping::ClipVolume,
    scene::Node as SceneNode,
    transforms::{CameraEdit, Transforms, clips::Clip},
};
use glam::{Mat4, Vec3};

fn spawn(w: &mut World, parent: Option<Entity>, x: f32) -> Entity {
    let local = Mat4::from_translation(Vec3::X * x);
    w.spawn(SceneNode {
        source_index: 0,
        parent,
        local,
        global: local,
    })
    .id()
}

struct Tree {
    a: Entity,
    a1: Entity,
    a2: Entity,
    a2a: Entity,
    b: Entity,
    b1: Entity,
}

/// A{ A1, A2{ A2a } } 与 B{ B1 } 两棵根树。
fn forest(w: &mut World) -> Tree {
    let a = spawn(w, None, 0.);
    let a1 = spawn(w, Some(a), 1.);
    let a2 = spawn(w, Some(a), 2.);
    let a2a = spawn(w, Some(a2), 3.);
    let b = spawn(w, None, 4.);
    let b1 = spawn(w, Some(b), 5.);
    Tree {
        a,
        a1,
        a2,
        a2a,
        b,
        b1,
    }
}

type Update = (usize, bool);

fn run(w: &mut World, edit: Edit) -> Result<()> {
    let op = operation(w, edit);
    let mut publish = |_: &mut World, _: SceneChange| -> Result<Update> { Ok((0, false)) };
    op.execute(&Transforms, w, &mut publish).map(|_| ())
}

fn undo(w: &mut World) -> Result<()> {
    Transforms.replay_with(w, false, |_, _| Ok(()))
}

fn redo(w: &mut World) -> Result<()> {
    Transforms.replay_with(w, true, |_, _| Ok(()))
}

fn camera(w: &mut World) -> Result<Orbit> {
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.);
    Transforms.attach_camera(w, cam);
    Ok(cam)
}

fn remember(w: &mut World, cam: Orbit) -> Result<Entity> {
    ViewEdit::new(w).remember(cam, 1.)?;
    let count = Views::read(w).shots().len();
    Ok(Views::read(w).numbered(count)?.id)
}

fn clip(w: &mut World, name: &str) -> Result<Entity> {
    let (id, _) = Transforms.create_clip(
        w,
        name,
        Mat4::IDENTITY,
        Clip {
            shape: ClipVolume::behind(5.),
            filter: Default::default(),
            enabled: true,
        },
        |_, _| Ok(()),
    )?;
    Ok(id)
}

#[test]
fn stateless_world_defaults_without_scanning() -> Result<()> {
    let mut w = World::new();
    assert_eq!(current(&w), 0);
    assert_eq!(revision(&w), 0);
    assert_eq!(
        list(&w),
        vec![Info {
            id: 0,
            name: "默认".into(),
            users: 0
        }]
    );
    let id = spawn(&mut w, None, 0.);
    assert_eq!(
        eye(&w, id),
        Eye {
            local: Rule::Inherit,
            visible: true,
            partial: false,
            blocked_by: None,
        }
    );
    assert!(hidden(&w).is_empty());
    // 无状态时结构同步直接透传，不建立任何掩码。
    let value = structure(&mut w, |w| -> Result<i32> {
        assert!(hidden(w).is_empty());
        Ok(7)
    })?;
    assert_eq!(value, 7);
    assert_eq!(revision(&w), 0);
    Ok(())
}

#[test]
fn incremental_masks_match_full_evaluation_with_shared_snapshots_and_replay() -> Result<()> {
    let mut w = World::new();
    let mut ids = Vec::new();
    for i in 0..127 {
        let parent = (i != 0).then(|| ids[(i - 1) / 2]);
        ids.push(spawn(&mut w, parent, i as f32));
    }
    materialize(&mut w);
    let _ = Trees.get(&mut w);
    let check = |w: &World| {
        let state = w.resource::<Table>().current_state();
        assert_eq!(current_mask(w).as_ref(), &compute(w, state));
    };
    // 含隐藏祖先、两条有隐藏项的兄弟枝、重复成员与父子交叉。
    run(&mut w, Edit::Set(vec![ids[3], ids[9], ids[12]], Rule::Hide))?;
    check(&w);
    let frozen = hidden(&w);
    let original = (*frozen).clone();
    run(&mut w, Edit::Set(vec![ids[126]], Rule::Show))?;
    assert!(Arc::ptr_eq(&frozen, &hidden(&w)));
    let mut seed = 9127u32;
    for step in 0..180 {
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ids[(seed as usize) % ids.len()]
        };
        let first = next();
        let picks = vec![first, next(), next(), next(), first];
        let old = revision(&w);
        run(
            &mut w,
            Edit::Set(picks, [Rule::Hide, Rule::Show, Rule::Inherit][step % 3]),
        )?;
        check(&w);
        if revision(&w) != old && step % 3 != 2 {
            undo(&mut w)?;
            check(&w);
            redo(&mut w)?;
            check(&w);
        }
        assert_eq!(*frozen, original, "增量写入不得污染冻结掩码");
    }
    Ok(())
}

#[test]
fn hide_propagates_and_show_cannot_cross_hidden_ancestor() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    let mask = hidden(&w);
    for id in [t.a, t.a1, t.a2, t.a2a] {
        assert!(mask.contains(&id));
        assert!(!eye(&w, id).visible);
    }
    assert!(!mask.contains(&t.b) && eye(&w, t.b).visible && !eye(&w, t.b).partial);
    // 自身隐藏的阻挡来源是自身；隐藏节点不算部分可见。
    assert_eq!(eye(&w, t.a).blocked_by, Some(t.a));
    assert_eq!(eye(&w, t.a2a).blocked_by, Some(t.a));
    assert!(!eye(&w, t.a).partial && !eye(&w, t.a2).partial);
    // 祖先隐藏时显式显示仍不可见，但局部规则保留。
    run(&mut w, Edit::Set(vec![t.a2a], Rule::Show))?;
    let eye_a2a = eye(&w, t.a2a);
    assert_eq!(eye_a2a.local, Rule::Show);
    assert!(!eye_a2a.visible);
    assert_eq!(eye_a2a.blocked_by, Some(t.a));
    run(&mut w, Edit::Set(vec![t.a], Rule::Inherit))?;
    assert!(eye(&w, t.a2a).visible);
    assert!(hidden(&w).is_empty());
    Ok(())
}

#[test]
fn partial_marks_visible_ancestors_and_keeps_child_rules() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    run(&mut w, Edit::Set(vec![t.a1], Rule::Hide))?;
    assert!(eye(&w, t.a).visible && eye(&w, t.a).partial);
    assert!(!eye(&w, t.a1).visible && !eye(&w, t.a1).partial);
    assert!(!eye(&w, t.b).partial);
    assert!(eye(&w, t.a2).visible && !eye(&w, t.a2).partial);
    // 关组再开组不抹掉原本隐藏的子项。
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    assert!(!eye(&w, t.a1).visible && eye(&w, t.a1).local == Rule::Hide);
    run(&mut w, Edit::Set(vec![t.a], Rule::Inherit))?;
    assert!(!eye(&w, t.a1).visible);
    assert!(eye(&w, t.a).partial);
    assert_eq!(eye(&w, t.a1).blocked_by, Some(t.a1));
    Ok(())
}

#[test]
fn nested_hide_reports_nearest_source() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    run(&mut w, Edit::Set(vec![t.a2], Rule::Hide))?;
    assert_eq!(eye(&w, t.a2).blocked_by, Some(t.a2));
    assert_eq!(eye(&w, t.a2a).blocked_by, Some(t.a2));
    assert_eq!(eye(&w, t.a1).blocked_by, Some(t.a));
    Ok(())
}

#[test]
fn display_edits_are_one_history_step_with_versions() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    let first = revision(&w);
    run(&mut w, Edit::Set(vec![t.b1], Rule::Hide))?;
    assert_ne!(revision(&w), first);
    assert_eq!(hidden(&w).len(), 5);
    undo(&mut w)?;
    assert_eq!(hidden(&w).len(), 4);
    assert!(!hidden(&w).contains(&t.b1));
    undo(&mut w)?;
    assert!(hidden(&w).is_empty());
    redo(&mut w)?;
    assert_eq!(hidden(&w).len(), 4);
    redo(&mut w)?;
    assert_eq!(hidden(&w).len(), 5);
    assert!(redo(&mut w).is_err());
    Ok(())
}

#[test]
fn stale_display_operation_is_rejected() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    let stale = operation(&w, Edit::Set(vec![t.a], Rule::Hide));
    run(&mut w, Edit::Set(vec![t.b], Rule::Hide))?;
    let mut publish = |_: &mut World, _: SceneChange| -> Result<Update> { Ok((0, false)) };
    let err = stale
        .execute(&Transforms, &mut w, &mut publish)
        .err()
        .expect("过期显示操作必须被拒绝");
    assert!(format!("{err}").contains("显示状态已变化"));
    assert!(!hidden(&w).contains(&t.a));
    Ok(())
}

#[test]
fn render_sync_failure_rolls_back_rules_and_version() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    let before = revision(&w);
    let op = operation(&w, Edit::Set(vec![t.a1], Rule::Show));
    let mut reject = |_: &mut World, _: SceneChange| -> Result<Update> {
        anyhow::bail!("模拟渲染同步失败")
    };
    assert!(op.execute(&Transforms, &mut w, &mut reject).is_err());
    assert_eq!(eye(&w, t.a1).local, Rule::Inherit);
    assert_eq!(revision(&w), before);
    assert!(hidden(&w).contains(&t.a1));
    // 失败不写历史：可撤销的仍是上一条成功记录。
    undo(&mut w)?;
    assert!(hidden(&w).is_empty());
    Ok(())
}

#[test]
fn switch_rename_duplicate_and_remove_states() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    run(&mut w, Edit::Rename("隐藏 A".into()))?;
    run(&mut w, Edit::Duplicate("副本".into()))?;
    assert_eq!(
        list(&w),
        vec![
            Info {
                id: 0,
                name: "隐藏 A".into(),
                users: 0
            },
            Info {
                id: 1,
                name: "副本".into(),
                users: 0
            },
        ]
    );
    assert_eq!(current(&w), 1);
    // 副本独立：改副本不影响原状态。
    run(&mut w, Edit::Set(vec![t.a], Rule::Show))?;
    assert!(hidden(&w).is_empty());
    run(&mut w, Edit::Switch(0))?;
    assert!(hidden(&w).contains(&t.a1));
    run(
        &mut w,
        Edit::Remove {
            state: 1,
            replacement: 0,
        },
    )?;
    assert_eq!(list(&w).len(), 1);
    // 最后一个状态不能删除；未知状态拒绝切换。
    assert!(
        run(
            &mut w,
            Edit::Remove {
                state: 0,
                replacement: 0
            }
        )
        .is_err()
    );
    assert!(run(&mut w, Edit::Switch(9)).is_err());
    // 撤销恢复被删状态与版本。
    undo(&mut w)?;
    assert_eq!(list(&w).len(), 2);
    run(
        &mut w,
        Edit::Remove {
            state: 0,
            replacement: 1,
        },
    )?;
    assert_eq!(current(&w), 1);
    Ok(())
}

#[test]
fn bookmarks_bind_current_state_and_duplicate_rebinds_only_recalled() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    let cam = camera(&mut w)?;
    let first = remember(&mut w, cam)?;
    let second = remember(&mut w, cam)?;
    assert_eq!(camera_state(&w, first), Some(0));
    assert_eq!(camera_state(&w, second), Some(0));
    assert_eq!(list(&w)[0].users, 2);
    // 取回第一个机位：recalled 上下文指向它。
    assert!(Transforms.edit_camera(&mut w, CameraEdit::FromEntity(first))?);
    assert_eq!(w.get_resource::<ViewState>().unwrap().recalled, Some(first));
    // 复制当前状态：活动视图与已取回机位跟随副本，另一个机位留在原状态。
    run(&mut w, Edit::Duplicate("机位 1".into()))?;
    let states = list(&w);
    assert_eq!(states.len(), 2);
    assert_eq!(states[0].users, 1);
    assert_eq!(states[1].users, 1);
    assert_eq!(current(&w), states[1].id);
    assert_eq!(camera_state(&w, first), Some(states[1].id));
    assert_eq!(camera_state(&w, second), Some(0));
    // 在副本里隐藏：只有跟随副本的机位看到隐藏。
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    run(&mut w, Edit::Switch(0))?;
    assert!(hidden(&w).is_empty());
    // 显式改绑：第二个机位绑定到副本，原状态无人引用。
    let copy = states[1].id;
    run(
        &mut w,
        Edit::Bind {
            camera: second,
            state: copy,
        },
    )?;
    let states = list(&w);
    assert_eq!(states[0].users, 0);
    assert_eq!(states[1].users, 2);
    // 删除仍在使用的状态必须明确改绑到现存状态。
    run(
        &mut w,
        Edit::Remove {
            state: copy,
            replacement: 0,
        },
    )?;
    assert_eq!(camera_state(&w, first), Some(0));
    assert_eq!(camera_state(&w, second), Some(0));
    assert!(hidden(&w).is_empty());
    Ok(())
}

#[test]
fn recall_switches_display_state_with_camera_history() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    let cam = camera(&mut w)?;
    let shot = remember(&mut w, cam)?;
    // 把机位改绑到带隐藏规则的新状态。
    run(&mut w, Edit::Duplicate("隐藏".into()))?;
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    let hidden_state = current(&w);
    assert_eq!(camera_state(&w, shot), Some(0));
    run(
        &mut w,
        Edit::Bind {
            camera: shot,
            state: hidden_state,
        },
    )?;
    run(&mut w, Edit::Switch(0))?;
    assert!(hidden(&w).is_empty());
    // 取回机位切到它绑定的状态。
    assert!(Transforms.edit_camera(&mut w, CameraEdit::FromEntity(shot))?);
    assert_eq!(current(&w), hidden_state);
    assert!(hidden(&w).contains(&t.a1));
    // 同一条历史：撤销同时恢复位姿上下文与显示状态。
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert_eq!(current(&w), 0);
    assert!(hidden(&w).is_empty());
    Transforms.replay_with(&mut w, true, |_, _| Ok(()))?;
    assert_eq!(current(&w), hidden_state);
    assert!(hidden(&w).contains(&t.a1));
    Ok(())
}

#[test]
fn clips_edit_keeps_saved_cameras_independent() -> Result<()> {
    let mut w = World::new();
    let cam = camera(&mut w)?;
    let a = clip(&mut w, "前板")?;
    let b = clip(&mut w, "后板")?;
    let select = |w: &mut World, ids: Vec<Entity>| -> Result<bool> {
        let set = ClipSet::only(w, ids)?;
        Transforms.edit_camera(w, CameraEdit::Clips(set))
    };
    assert!(select(&mut w, vec![a])?);
    let first = remember(&mut w, cam)?;
    assert!(select(&mut w, vec![b])?);
    let second = remember(&mut w, cam)?;
    assert_eq!(
        Views::read(&w).numbered(1)?.frame()?.clips().ids(),
        Some([a].as_slice())
    );
    assert_eq!(
        Views::read(&w).numbered(2)?.frame()?.clips().ids(),
        Some([b].as_slice())
    );
    let first_state = camera_state(&w, first).unwrap();
    let second_state = camera_state(&w, second).unwrap();
    assert_ne!(first_state, second_state);
    // 活动视图改框名单时先分离副本，旧机位保持原名单。
    assert_ne!(current(&w), first_state);
    assert!(select(&mut w, vec![])?);
    assert_eq!(
        Views::read(&w).numbered(1)?.frame()?.clips().ids(),
        Some([a].as_slice())
    );
    assert_eq!(
        Views::read(&w).numbered(2)?.frame()?.clips().ids(),
        Some([b].as_slice())
    );
    assert_ne!(current(&w), second_state);
    // 取回第一个机位恢复它自己的名单。
    assert!(Transforms.edit_camera(&mut w, CameraEdit::FromEntity(first))?);
    assert_eq!(current(&w), first_state);
    assert_eq!(Views::read(&w).current_clips().ids(), Some([a].as_slice()));
    Ok(())
}

#[test]
fn structure_recomputes_for_new_topology_and_rolls_back() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    run(&mut w, Edit::Set(vec![t.a], Rule::Hide))?;
    let before = revision(&w);
    let reparent = |w: &mut World, parent: Option<Entity>| {
        w.get_mut::<SceneNode>(t.b).unwrap().parent = parent;
        w.get_resource_or_init::<crate::transforms::HierarchyRevision>()
            .0 += 1;
    };
    reparent(&mut w, Some(t.a));
    // 同步失败：掩码随发布回滚，版本不前移。
    let refused = structure(&mut w, |w| -> Result<()> {
        assert!(hidden(w).contains(&t.b));
        anyhow::bail!("模拟发布失败")
    });
    assert!(refused.is_err());
    assert!(!hidden(&w).contains(&t.b));
    assert_eq!(revision(&w), before);
    reparent(&mut w, None);
    assert!(!hidden(&w).contains(&t.b));
    // 成功发布：新拓扑的掩码在同步前就绪，并推进显示版本。
    reparent(&mut w, Some(t.a));
    structure(&mut w, |w| -> Result<()> {
        assert!(hidden(w).contains(&t.b));
        Ok(())
    })?;
    assert!(hidden(&w).contains(&t.b));
    assert_ne!(revision(&w), before);
    // 纯改框名单不改变显隐：结构同步不重建掩码。
    Ok(())
}

#[test]
fn exchange_snapshot_restore_merge_and_paste() -> Result<()> {
    let mut src = World::new();
    let t = forest(&mut src);
    run(&mut src, Edit::Set(vec![t.a], Rule::Hide))?;
    run(&mut src, Edit::Rename("隐藏".into()))?;
    run(&mut src, Edit::Duplicate("副本".into()))?;
    let cam = camera(&mut src)?;
    let shot = remember(&mut src, cam)?;
    run(
        &mut src,
        Edit::Bind {
            camera: shot,
            state: 0,
        },
    )?;
    let snap = snapshot(&src);
    assert_eq!(snap.current, 1);
    assert_eq!(snap.states.len(), 2);
    assert_eq!(snap.states[0].rules, vec![(t.a, Rule::Hide)]);
    assert_eq!(snap.states[0].clips, ClipChoice::Scene);
    assert_eq!(snap.bindings, vec![(shot, 0)]);
    // 整表替换到新文档：实体由存档层映射（副本状态同样带原规则）。
    let mut dst = World::new();
    let d = forest(&mut dst);
    let mut moved = snap.clone();
    for state in &mut moved.states {
        state.rules = vec![(d.a, Rule::Hide)];
    }
    moved.bindings.clear();
    restore(&mut dst, &moved)?;
    assert_eq!(current(&dst), 1);
    assert!(hidden(&dst).contains(&d.a1));
    run(&mut dst, Edit::Switch(0))?;
    assert!(hidden(&dst).contains(&d.a1));
    // 追加：来源状态分配新编号，规则按映射重排，目标当前状态不变。
    let mut target = World::new();
    let g = forest(&mut target);
    run(&mut target, Edit::Set(vec![g.b], Rule::Hide))?;
    run(&mut target, Edit::Rename("目标".into()))?;
    let map: HashMap<Entity, Entity> = [
        (t.a, g.a),
        (t.a1, g.a1),
        (t.a2, g.a2),
        (t.a2a, g.a2a),
        (t.b, g.b),
        (t.b1, g.b1),
    ]
    .into_iter()
    .collect();
    let ids = merge(&mut target, &snap, &map)?;
    assert_eq!(ids.len(), 2);
    assert!(ids.values().all(|id| *id >= 1));
    assert_eq!(current(&target), 0);
    assert_eq!(list(&target)[0].name, "目标");
    assert_eq!(list(&target).len(), 3);
    run(&mut target, Edit::Switch(ids[&0]))?;
    assert!(hidden(&target).contains(&g.a1));
    // 粘贴：只并入当前状态的规则，不新增状态也不改当前选择。
    let states = list(&target).len();
    let current_before = current(&target);
    paste(&mut target, &[(g.a1, Rule::Show)])?;
    assert_eq!(list(&target).len(), states);
    assert_eq!(current(&target), current_before);
    assert_eq!(eye(&target, g.a1).local, Rule::Show);
    assert!(!eye(&target, g.a1).visible);
    paste(&mut target, &[(g.a1, Rule::Inherit)])?;
    assert_eq!(eye(&target, g.a1).local, Rule::Inherit);
    Ok(())
}

#[test]
fn forgotten_entities_drop_rules_only_after_release() -> Result<()> {
    let mut w = World::new();
    let t = forest(&mut w);
    run(&mut w, Edit::Set(vec![t.a1], Rule::Hide))?;
    assert_eq!(snapshot(&w).states[0].rules.len(), 1);
    // 停放（撤销删除）期间保留引用：这里直接模拟实体消失后再清理。
    w.despawn(t.a1);
    assert_eq!(snapshot(&w).states[0].rules.len(), 1);
    forget(&mut w);
    assert!(snapshot(&w).states[0].rules.is_empty());
    assert!(hidden(&w).is_empty());
    Ok(())
}

#[test]
#[ignore = "规模基准：cargo test --lib --release --offline --locked --target-dir target/work157 display -- --ignored --nocapture"]
fn display_scale_benchmark() -> Result<()> {
    for nodes in [10_000usize, 100_000] {
        scale_benchmark(nodes)?;
    }
    Ok(())
}

fn pct(samples: &mut [std::time::Duration], p: usize) -> f64 {
    samples.sort_unstable();
    let n = samples.len();
    samples[(n * p).div_ceil(100).saturating_sub(1)].as_secs_f64() * 1000.
}

/// 一万/十万节点：切状态（热缓存）、切一个小分支、局部单节点显隐，以及进程常驻内存。
fn scale_benchmark(nodes: usize) -> Result<()> {
    use std::time::Instant;
    const RUNS: usize = 200;
    #[cfg(windows)]
    memory("before");
    let mut w = World::new();
    // 每组一个根节点和 9 个子节点，共 nodes 个。
    let mut roots = Vec::new();
    let mut children = Vec::new();
    for group in 0..(nodes / 10) {
        let root = spawn(&mut w, None, group as f32);
        roots.push(root);
        for i in 0..9 {
            children.push(spawn(&mut w, Some(root), i as f32));
        }
    }
    assert!(w.entity_count() as usize >= nodes);
    let cam = camera(&mut w)?;
    remember(&mut w, cam)?;
    // 无规则状态 + 带规则副本（隐藏 1/10 的根组）。
    run(&mut w, Edit::Duplicate("隐藏".into()))?;
    let hidden_state = current(&w);
    let hide_roots: Vec<Entity> = roots.iter().copied().step_by(10).collect();
    run(&mut w, Edit::Set(hide_roots.clone(), Rule::Hide))?;
    let plain_state = 0;
    assert_eq!(hidden(&w).len(), hide_roots.len() * 10);
    #[cfg(windows)]
    memory("built");
    // 切状态：每次只计时一次真实切换（不含撤销）；两状态交替，每次当前指针都改变。
    let mut switching = Vec::with_capacity(RUNS * 2);
    for i in 0..(RUNS * 2) {
        let target = if i % 2 == 0 {
            plain_state
        } else {
            hidden_state
        };
        let start = Instant::now();
        run(&mut w, Edit::Switch(target))?;
        switching.push(start.elapsed());
    }
    // 切小分支：隐藏/恢复一个根组（自身加 9 个子项），每次只计时一次真实规则改变。
    let branch = roots[1];
    let mut branch_toggle = Vec::with_capacity(RUNS);
    for i in 0..RUNS {
        let rule = if i % 2 == 0 {
            Rule::Hide
        } else {
            Rule::Inherit
        };
        let start = Instant::now();
        run(&mut w, Edit::Set(vec![branch], rule))?;
        branch_toggle.push(start.elapsed());
    }
    // 局部单节点显隐：Show 与 Inherit 交替，每次都是真实规则改变。
    let target = children[10];
    let mut toggling = Vec::with_capacity(RUNS);
    for i in 0..RUNS {
        let rule = if i % 2 == 0 {
            Rule::Show
        } else {
            Rule::Inherit
        };
        let start = Instant::now();
        run(&mut w, Edit::Set(vec![target], rule))?;
        toggling.push(start.elapsed());
    }
    // 静帧：重复读取已缓存隐藏集。
    let start = Instant::now();
    for _ in 0..100_000 {
        let _ = hidden(&w);
    }
    let cached_read_ns = start.elapsed().as_nanos() / 100_000;
    println!(
        "display_scale nodes={nodes} runs={RUNS} switch_p50_ms={:.3} switch_p95_ms={:.3} branch_p50_ms={:.3} branch_p95_ms={:.3} toggle_p50_ms={:.3} toggle_p95_ms={:.3} cached_hidden_read_ns={cached_read_ns}",
        pct(&mut switching, 50),
        pct(&mut switching, 95),
        pct(&mut branch_toggle, 50),
        pct(&mut branch_toggle, 95),
        pct(&mut toggling, 50),
        pct(&mut toggling, 95),
    );
    #[cfg(windows)]
    memory("after_bench");
    Ok(())
}

/// 与主程序基准同口径的进程常驻内存（私有提交量 / 工作集），测试进程内直接读取。
#[cfg(windows)]
fn memory(tag: &str) {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of_val(&counters) as u32;
    counters.cb = size;
    // SAFETY: 当前进程伪句柄无需关闭；cb 覆盖完整结构。
    if unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            std::ptr::from_mut(&mut counters).cast(),
            size,
        )
    } != 0
    {
        println!(
            "memory tag={tag} private_bytes={} working_set={} peak_working_set={}",
            counters.PrivateUsage, counters.WorkingSetSize, counters.PeakWorkingSetSize
        );
    }
}
