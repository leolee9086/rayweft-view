use super::*;
use crate::hierarchy::Trees;
use glam::Vec3;

fn root() -> Node {
    Node {
        source_index: 0,
        parent: None,
        local: Mat4::IDENTITY,
        global: Mat4::IDENTITY,
    }
}
fn create(w: &mut World) -> Result<Entity> {
    Ok(Transforms.create_root(w, root(), |_, _| Ok(()))?.0)
}
fn play(w: &mut World, redo: bool) -> Result<SceneChange> {
    Transforms.replay_with(w, redo, |_, change| Ok(change))
}

/// 函数项对任意借用生命周期都满足 FnMut 约束；闭包变量在多次传入时会被固定成单一生命周期。
fn no_sync(_: &mut World, _: &[Entity]) -> Result<()> {
    Ok(())
}

fn fail_sync(_: &mut World, _: &[Entity]) -> Result<()> {
    anyhow::bail!("模拟同步失败")
}

#[test]
fn creation_reuses_handle_and_orders_pose_parent_and_navigation() -> Result<()> {
    let mut w = World::new();
    let parent = w.spawn(root()).id();
    let start = crate::camera::Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).with_pose(
        Vec3::ZERO,
        glam::Quat::IDENTITY,
        2.,
    )?;
    Transforms.attach_camera(&mut w, start);
    let camera = super::super::active_camera(&w).unwrap();
    let move_camera = |w: &mut World, x| -> Result<bool> {
        Transforms.navigation(w, start.with_pose(Vec3::X * x, glam::Quat::IDENTITY, 2.)?)
    };
    move_camera(&mut w, 1.)?;
    let id = create(&mut w)?;
    Trees.select(&mut w, id)?;
    let handle = id.to_bits().to_string();
    Transforms.reparent(&mut w, id, Some(parent))?;
    Transforms.world_batch(
        &mut w,
        &[parent, id],
        Mat4::from_translation(Vec3::Y),
        |_, _| Ok(()),
    )?;
    move_camera(&mut w, 2.)?;
    move_camera(&mut w, 3.)?;
    play(&mut w, false)?;
    assert_eq!(w.get::<Node>(camera).unwrap().global.w_axis.x, 1.);
    play(&mut w, false)?;
    play(&mut w, false)?;
    assert!(Trees.get(&mut w).roots.contains(&id));
    assert!(matches!(play(&mut w,false)?, SceneChange::Removed(e) if e == id));
    assert_eq!(Trees.selected(&w), None);
    assert!(!Trees.get(&mut w).nodes.contains_key(&id));
    assert!(Transforms.resolve(&w, &handle).is_err());
    assert!(!w.query::<Entity>().iter(&w).any(|e| e == id));
    play(&mut w, false)?;
    assert_eq!(w.get::<Node>(camera).unwrap().global, Mat4::IDENTITY);
    play(&mut w, true)?;
    assert!(matches!(play(&mut w,true)?, SceneChange::Inserted(e) if e == id));
    assert_eq!(Transforms.resolve(&w, &handle)?, id);
    assert_eq!(Trees.selected(&w), Some(id));
    play(&mut w, true)?;
    play(&mut w, true)?;
    assert_eq!(Trees.get(&mut w).nodes[&parent].children, [id]);
    assert_eq!(w.get::<Node>(id).unwrap().global.w_axis.y, 1.);
    Ok(())
}

#[test]
fn rejected_binding_keeps_selection_pose_and_history_cursor() -> Result<()> {
    let mut w = World::new();
    let id = create(&mut w)?;
    Trees.select(&mut w, id)?;
    let reject =
        |_: &mut World, _: SceneChange| -> Result<()> { anyhow::bail!("模拟绑定失败") };
    assert!(Transforms.replay_with(&mut w, false, reject).is_err());
    assert_eq!(Trees.selected(&w), Some(id));
    play(&mut w, false)?;
    assert!(Transforms.replay_with(&mut w, true, reject).is_err());
    assert!(w.get::<Node>(id).is_none());
    let mut rejected = None;
    let failed = Transforms.create_root(&mut w, root(), |_, entity| -> Result<()> {
        rejected = Some(entity);
        anyhow::bail!("加载失败")
    });
    assert!(failed.is_err());
    assert!(w.get_entity(rejected.unwrap()).is_err());
    play(&mut w, true)?;
    Transforms.begin(&mut w, id)?;
    assert!(create(&mut w).is_err());
    Transforms.translate_to(&mut w, Vec3::X)?;
    Transforms.commit(&mut w)?;
    let mut calls = 0;
    let result = Transforms.replay_with(&mut w, false, |_, _| {
        calls += 1;
        ensure!(calls > 1, "模拟位姿提交失败");
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(calls, 2);
    assert_eq!(w.get::<Node>(id).unwrap().local.w_axis.x, 1.);
    play(&mut w, false)?;
    assert_eq!(w.get::<Node>(id).unwrap().local, Mat4::IDENTITY);
    Ok(())
}

#[test]
fn abandoned_branch_reclaims_only_parked_entities() -> Result<()> {
    let mut w = World::new();
    let keep = create(&mut w)?;
    let old = create(&mut w)?;
    let child = w
        .spawn(Node {
            parent: Some(old),
            ..root()
        })
        .id();
    assert!(play(&mut w, false).is_err());
    w.despawn(child);
    play(&mut w, false)?;
    // 无位移的拖动保留重做。新操作才分叉，之后旧句柄彻底失效。
    Transforms.begin(&mut w, keep)?;
    Transforms.commit(&mut w)?;
    assert!(w.get::<Parked>(old).is_some());
    Transforms.world_batch(&mut w, &[keep], Mat4::from_translation(Vec3::X), |_, _| {
        Ok(())
    })?;
    assert!(w.get_entity(old).is_err());
    assert!(play(&mut w, true).is_err());
    let orphan = create(&mut w)?;
    play(&mut w, false)?;
    Transforms.invalidate_history(&mut w);
    assert!(w.get_entity(orphan).is_err());
    assert!(w.get::<Node>(keep).is_some());
    Ok(())
}

#[test]
fn live_pose_gesture_merges_cancels_and_rejects_invalid_or_stale() -> Result<()> {
    use crate::transforms::LiveGesture;
    let mut w = World::new();
    let id = w.spawn(root()).id();
    let gesture = LiveGesture::default();
    Transforms.edit_local_live(
        &mut w,
        id,
        Mat4::from_translation(Vec3::X),
        &gesture,
        no_sync,
    )?;
    Transforms.edit_local_live(
        &mut w,
        id,
        Mat4::from_translation(Vec3::X * 2.),
        &gesture,
        no_sync,
    )?;
    assert_eq!(w.get::<Node>(id).unwrap().local.w_axis.x, 2.);
    // 同一手势的连续采样只占一步撤销。
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(id).unwrap().local, Mat4::IDENTITY);
    assert!(Transforms.undo(&mut w).is_err());
    Transforms.redo(&mut w)?;
    assert_eq!(w.get::<Node>(id).unwrap().local.w_axis.x, 2.);
    // 手势回到起点：整条记录撤回，不留下净零步骤。
    Transforms.edit_local_live(&mut w, id, Mat4::IDENTITY, &gesture, no_sync)?;
    assert_eq!(w.get::<Node>(id).unwrap().local, Mat4::IDENTITY);
    assert!(Transforms.redo(&mut w).is_err());
    // 新身份不合并：新的一次编辑独立成步。
    let other = LiveGesture::default();
    Transforms.edit_local_live(
        &mut w,
        id,
        Mat4::from_translation(Vec3::X * 3.),
        &other,
        no_sync,
    )?;
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(id).unwrap().local, Mat4::IDENTITY);
    assert!(Transforms.undo(&mut w).is_err());
    // 不可逆、非有限与已删除实体都在事务前拒绝，不产生历史。
    assert!(
        Transforms
            .edit_local_live(
                &mut w,
                id,
                Mat4::from_scale(Vec3::new(0., 1., 1.)),
                &other,
                no_sync
            )
            .is_err()
    );
    let mut bad = Mat4::IDENTITY;
    bad.w_axis.y = f32::INFINITY;
    assert!(
        Transforms
            .edit_local_live(&mut w, id, bad, &other, no_sync)
            .is_err()
    );
    w.despawn(id);
    assert!(
        Transforms
            .edit_local_live(&mut w, id, Mat4::IDENTITY, &other, no_sync)
            .is_err()
    );
    assert!(Transforms.undo(&mut w).is_err());
    Ok(())
}

#[test]
fn live_world_gesture_merges_and_rolls_back_failed_sync() -> Result<()> {
    use crate::transforms::{LiveGesture, PivotMode, WorldEdit};
    let mut w = World::new();
    let a = w.spawn(root()).id();
    let b = w
        .spawn(Node {
            local: Mat4::from_translation(Vec3::X * 2.),
            global: Mat4::from_translation(Vec3::X * 2.),
            ..root()
        })
        .id();
    let gesture = LiveGesture::default();
    let shift = WorldEdit {
        translation: Some([1., 0., 0.]),
        ..Default::default()
    };
    Transforms.world_edit_live(&mut w, &[a, b], shift, PivotMode::Fixed, &gesture, no_sync)?;
    Transforms.world_edit_live(&mut w, &[a, b], shift, PivotMode::Fixed, &gesture, no_sync)?;
    assert_eq!(w.get::<Node>(a).unwrap().local.w_axis.x, 2.);
    assert_eq!(w.get::<Node>(b).unwrap().local.w_axis.x, 4.);
    // 同步失败：两个根都恢复，不写历史也不截断重做分支。
    let failed = Transforms.world_edit_live(
        &mut w,
        &[a, b],
        shift,
        PivotMode::Fixed,
        &gesture,
        fail_sync,
    );
    assert!(failed.is_err());
    assert_eq!(w.get::<Node>(a).unwrap().local.w_axis.x, 2.);
    assert_eq!(w.get::<Node>(b).unwrap().local.w_axis.x, 4.);
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(a).unwrap().local.w_axis.x, 0.);
    assert_eq!(w.get::<Node>(b).unwrap().local.w_axis.x, 2.);
    assert!(Transforms.undo(&mut w).is_err());
    // 过期句柄整单拒绝，不移动仍在的根。
    w.despawn(b);
    let stale =
        Transforms.world_edit_live(&mut w, &[a, b], shift, PivotMode::Fixed, &gesture, no_sync);
    assert!(stale.is_err());
    assert_eq!(w.get::<Node>(a).unwrap().local.w_axis.x, 0.);
    Ok(())
}

#[test]
fn live_pose_merge_matches_roots_by_entity_not_iteration_order() -> Result<()> {
    use crate::transforms::LiveGesture;
    use std::sync::Arc;
    let mut w = World::new();
    let a = w.spawn(root()).id();
    let b = w
        .spawn(Node {
            local: Mat4::from_translation(Vec3::X * 2.),
            global: Mat4::from_translation(Vec3::X * 2.),
            ..root()
        })
        .id();
    let gesture = LiveGesture::default();
    let edit = |id, before, after| Edit {
        id,
        parent: None,
        next_parent: None,
        before,
        after,
    };
    let (a1, a2, a3) = (
        Mat4::IDENTITY,
        Mat4::from_translation(Vec3::X),
        Mat4::from_translation(Vec3::X * 2.),
    );
    let (b1, b2, b3) = (
        Mat4::from_translation(Vec3::X * 2.),
        Mat4::from_translation(Vec3::X * 3.),
        Mat4::from_translation(Vec3::X * 4.),
    );
    w.init_resource::<History>();
    History::push(
        &mut w,
        Entry::Pose(
            Arc::from([edit(a, a1, a2), edit(b, b1, b2)]),
            Some(gesture.clone()),
        ),
    );
    // for_each_root 用 HashSet 遍历根：第二次采样的根顺序与第一次相反，仍必须合并。
    History::push(
        &mut w,
        Entry::Pose(
            Arc::from([edit(b, b2, b3), edit(a, a2, a3)]),
            Some(gesture.clone()),
        ),
    );
    w.get_mut::<Node>(a).unwrap().local = a3;
    w.get_mut::<Node>(b).unwrap().local = b3;
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(a).unwrap().local, a1);
    assert_eq!(w.get::<Node>(b).unwrap().local, b1);
    assert!(Transforms.undo(&mut w).is_err());
    Ok(())
}
