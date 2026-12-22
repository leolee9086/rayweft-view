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
