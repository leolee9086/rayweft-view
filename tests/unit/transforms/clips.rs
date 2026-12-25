use super::*;
use crate::{picking::Picking, scene::Primitive};
use glam::Vec3;

#[test]
fn clip_boundary_drag_preview_abort_and_history() -> Result<()> {
    let (mut w, near, far) = setup();
    let (id, ()) = Transforms.create_clip(&mut w, "近板", Mat4::IDENTITY, only(near), ok)?;
    let initial = clip(&w, id).unwrap().shape;
    let grip = Grip::new(initial, [0, 0, 1]).unwrap();
    assert!(Grip::new(initial, [1, 0, 1]).is_none());
    assert_eq!(hit(&mut w), Some(far));
    let start = |w: &mut World| Transforms.begin_boundary(w, id, initial, Mat4::IDENTITY, grip);
    let step =
        |w: &mut World, dz, end| Transforms.sample_boundary(w, [0., 0., dz], end, |_, _| Ok(()));
    start(&mut w)?;
    step(&mut w, 4., None)?;
    assert_eq!(hit(&mut w), Some(near));
    assert!(Transforms.replay_with(&mut w, false, ok).is_err());
    assert!(Transforms.begin_world(&mut w, &[id]).is_err());
    assert!(
        Transforms
            .sample_boundary(&mut w, [0.; 3], None, |_, _| Err::<(), _>(anyhow::anyhow!(
                "模拟视口失败"
            )))
            .is_err()
    );
    assert_eq!(hit(&mut w), Some(near));
    step(&mut w, 9., Some(false))?;
    assert_eq!(hit(&mut w), Some(far));
    assert_eq!(clip(&w, id).unwrap().shape, initial);
    start(&mut w)?;
    step(&mut w, 1., None)?;
    step(&mut w, 4., None)?;
    step(&mut w, 4., Some(true))?;
    assert_eq!(clip(&w, id).unwrap().shape.bounds().1[2], Some(-1.));
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(clip(&w, id).unwrap().shape, initial);
    assert_eq!(hit(&mut w), Some(far));
    // 取消不能截断上次提交的重做分支。
    start(&mut w)?;
    step(&mut w, 1., None)?;
    step(&mut w, 0., Some(false))?;
    Transforms.replay_with(&mut w, true, ok)?;
    assert_eq!(hit(&mut w), Some(near));
    assert_eq!(w.get::<Node>(id).unwrap().global, Mat4::IDENTITY);
    Ok(())
}

#[test]
fn clip_boundary_opposite_side_and_open_faces() -> Result<()> {
    let shape = ClipVolume::new([Some(-1.); 3], [Some(3.); 3])?;
    for sides in [[-1, 0, 0], [-1, 1, 0], [-1, 1, -1]] {
        let grip = Grip::new(shape, sides).unwrap();
        let (lo, hi) = grip.displaced(shape, [1., 2., -2.])?.bounds();
        assert_eq!(
            lo,
            [
                Some(0.),
                Some(-1.),
                Some(if sides[2] == 0 { -1. } else { -3. })
            ]
        );
        assert_eq!(
            hi,
            [
                Some(3.),
                Some(if sides[1] == 0 { 3. } else { 5. }),
                Some(3.)
            ]
        );
        assert!(grip.displaced(shape, [6., 0., 0.])?.bounds().0[0].unwrap() < 3.);
    }
    Ok(())
}

fn setup() -> (World, Entity, Entity) {
    let mut w = World::new();
    let shared = Geometry(
        vec![Primitive {
            positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            normals: vec![],
            uv: vec![],
            color: [1.; 4],
            image: None,
            material: None,
        }]
        .into(),
    );
    let mut spawn = |z| {
        let m = Mat4::from_translation(Vec3::Z * z);
        w.spawn((
            Node {
                source_index: 0,
                parent: None,
                local: m,
                global: m,
            },
            shared.clone(),
        ))
        .id()
    };
    let near = spawn(-2.);
    let far = spawn(-4.);
    (w, near, far)
}

fn only(id: Entity) -> Clip {
    Clip {
        shape: ClipVolume::behind(5.),
        filter: Arc::new(Filter {
            include: Some([id].into()),
            ..Default::default()
        }),
        enabled: true,
    }
}

fn hit(w: &mut World) -> Option<Entity> {
    Picking.ray(w, Vec3::ZERO, Vec3::NEG_Z).map(|h| h.entity)
}

fn ok(_: &mut World, _: SceneChange) -> Result<()> {
    Ok(())
}
fn reject(_: &mut World, _: SceneChange) -> Result<()> {
    anyhow::bail!("模拟同步失败")
}

#[test]
fn bookmark_clips_follow_live_nodes_and_share_camera_history() -> Result<()> {
    use crate::{camera::Orbit, transforms::CameraEdit};
    let (mut w, near, far) = setup();
    let camera = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.);
    Transforms.attach_camera(&mut w, camera);
    let (a, ()) = Transforms.create_clip(&mut w, "同名", Mat4::IDENTITY, only(near), ok)?;
    let (b, ()) = Transforms.create_clip(&mut w, "同名", Mat4::IDENTITY, only(far), ok)?;
    assert_eq!(hit(&mut w), None);
    let select = |w: &mut World, ids| {
        let set = ClipSet::only(w, ids)?;
        Transforms.edit_camera(w, CameraEdit::Clips(set))
    };
    assert!(select(&mut w, vec![near]).is_err());
    assert!(select(&mut w, vec![a, a])?);
    assert!(!select(&mut w, vec![a])?);
    assert_eq!(hit(&mut w), Some(far));
    crate::camera::ViewEdit::new(&mut w).remember(camera, 1.)?;
    let frame = crate::camera::Views::read(&w).shot(1)?;
    assert_eq!(frame.clips().ids(), Some([a].as_slice()));
    assert!(select(&mut w, vec![b])?);
    assert_eq!(hit(&mut w), Some(near));
    // 姿态完全相同时切换引用也必须入栈；发布失败则历史和拾取同时回到原位。
    assert!(Transforms.edit_camera(&mut w, CameraEdit::Bookmark(frame.clone()))?);
    assert_eq!(hit(&mut w), Some(far));
    assert!(Transforms.replay_with(&mut w, false, reject).is_err());
    assert_eq!(hit(&mut w), Some(far));
    Transforms.undo(&mut w)?;
    assert_eq!(hit(&mut w), Some(near));
    Transforms.redo(&mut w)?;
    assert_eq!(hit(&mut w), Some(far));
    Transforms.delete_branch(&mut w, a, ok)?;
    assert_eq!(hit(&mut w), Some(near));
    assert!(w.resource::<Visibility>().is_empty());
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(hit(&mut w), Some(far));
    let mut changed = only(near);
    changed.enabled = false;
    Transforms.configure_clip(&mut w, a, changed, ok)?;
    assert!(select(&mut w, vec![])?);
    Transforms.edit_camera(&mut w, CameraEdit::Bookmark(frame.clone()))?;
    assert_eq!(hit(&mut w), Some(near));
    assert!(w.resource::<Visibility>().is_empty());
    let (mut other, _, _) = setup();
    Transforms.attach_camera(&mut other, camera);
    assert!(
        Transforms
            .edit_camera(&mut other, CameraEdit::Bookmark(frame))
            .is_err()
    );
    assert!(Transforms.undo(&mut other).is_err());
    Ok(())
}

#[test]
fn bookmark_recall_restores_pose_and_clip_set_in_one_step() -> Result<()> {
    use crate::{camera::Orbit, transforms::CameraEdit};
    let (mut w, near, far) = setup();
    let mut live = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.);
    Transforms.attach_camera(&mut w, live);
    Transforms.create_clip(&mut w, "前片", Mat4::IDENTITY, only(near), ok)?;
    let scene = crate::camera::Frame::capture(live, 1.)?;
    let empty = ClipSet::only(&w, vec![])?;
    Transforms.edit_camera(&mut w, CameraEdit::Clips(empty))?;
    assert_eq!(hit(&mut w), Some(near));
    let zoom = live.with_vertical_fov(25.)?;
    Transforms.edit_camera(&mut w, CameraEdit::Recall(zoom))?;
    Transforms.edit_camera(&mut w, CameraEdit::Bookmark(scene.clone()))?;
    assert_eq!(hit(&mut w), Some(far));
    Transforms.undo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live == zoom);
    assert_eq!(hit(&mut w), Some(near));
    Transforms.redo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && scene.matches(live));
    assert_eq!(hit(&mut w), Some(far));
    Ok(())
}

#[test]
fn instance_filters_and_history_publish_only_after_validation() -> Result<()> {
    let (mut w, near, far) = setup();
    let (a, ()) =
        Transforms.create_clip(&mut w, "前片", Mat4::IDENTITY, only(near), |w, change| {
            assert!(matches!(change, SceneChange::Inserted(_)));
            assert_eq!(hit(w), Some(far));
            Ok(())
        })?;
    let first = w.resource::<Visibility>().clone();
    assert!(
        Transforms
            .configure_clip(&mut w, a, only(far), reject)
            .is_err()
    );
    assert!(first.same_snapshot(w.resource::<Visibility>()));
    assert_eq!(clip(&w, a), Some(&only(near)));
    assert!(Transforms.configure_clip(&mut w, a, only(a), ok).is_err());
    let before_delete = clip(&w, a).unwrap().clone();
    let snapshot_before_delete = w.resource::<Visibility>().clone();
    Transforms.delete_branch(&mut w, near, reject).unwrap_err();
    assert_eq!(clip(&w, a), Some(&before_delete));
    assert!(snapshot_before_delete.same_snapshot(w.resource::<Visibility>()));
    Transforms.delete_branch(&mut w, near, ok)?;
    assert_eq!(
        clip(&w, a).unwrap().filter.include,
        Some(Default::default())
    );
    assert_eq!(hit(&mut w), Some(far));
    assert!(Transforms.replay_with(&mut w, false, reject).is_err());
    assert_eq!(
        clip(&w, a).unwrap().filter.include,
        Some(Default::default())
    );
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(clip(&w, a), Some(&before_delete));
    assert_eq!(hit(&mut w), Some(far));
    let snapshot_before_failed_redo = w.resource::<Visibility>().clone();
    assert!(Transforms.replay_with(&mut w, true, reject).is_err());
    assert_eq!(clip(&w, a), Some(&before_delete));
    assert!(snapshot_before_failed_redo.same_snapshot(w.resource::<Visibility>()));
    Transforms.replay_with(&mut w, true, ok)?;
    assert_eq!(
        clip(&w, a).unwrap().filter.include,
        Some(Default::default())
    );
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(clip(&w, a), Some(&before_delete));
    assert_eq!(hit(&mut w), Some(far));
    let mut off = only(near);
    off.enabled = false;
    Transforms.configure_clip(&mut w, a, off, ok)?;
    assert_eq!(hit(&mut w), Some(near));
    assert!(Transforms.replay_with(&mut w, false, reject).is_err());
    assert_eq!(hit(&mut w), Some(near));
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(hit(&mut w), Some(far));
    assert!(
        Transforms
            .configure_clip(&mut w, a, only(near), reject)?
            .is_none()
    );
    assert!(
        Transforms
            .create_clip(&mut w, "错误", Mat4::ZERO, only(near), ok)
            .is_err()
    );
    assert!(
        Transforms
            .create_clip(&mut w, "错误", Mat4::IDENTITY, only(far), reject)
            .is_err()
    );
    Transforms.replay_with(&mut w, true, ok)?;
    assert_eq!(hit(&mut w), Some(near));
    Transforms.replay_with(&mut w, false, ok)?;
    assert!(Transforms.replay_with(&mut w, false, reject).is_err());
    assert_eq!(hit(&mut w), Some(far));
    Transforms.replay_with(&mut w, false, ok)?;
    assert!(!w.contains_resource::<Visibility>());
    assert!(clip(&w, a).is_none());
    assert!(Transforms.replay_with(&mut w, true, reject).is_err());
    assert!(!w.contains_resource::<Visibility>());
    Transforms.replay_with(&mut w, true, ok)?;
    let (b, ()) = Transforms.create_clip(&mut w, "后片", Mat4::IDENTITY, only(far), ok)?;
    assert_eq!(hit(&mut w), None);
    Transforms.delete_branch(&mut w, b, ok)?;
    assert_eq!(hit(&mut w), Some(far));
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(hit(&mut w), None);
    Ok(())
}

#[test]
fn queued_clip_operations_keep_history_and_visibility_atomic() -> Result<()> {
    use crate::transforms::{
        clip_edit::{Edit, Targets},
        operation::Target,
    };
    let (mut w, near, far) = setup();
    let handles = |ids: &[Entity]| ids.iter().map(|id| id.to_bits().to_string()).collect();
    let edit = Edit {
        upper: Some([None, None, Some(-5.)]),
        filter: Some(Targets {
            include: Some(handles(&[near, far])),
            exclude: handles(&[far]),
        }),
        ..Default::default()
    };
    let create = || edit.clone().create("剖切".into(), [0.; 3]);
    let mut reject = |_: &mut World, _| anyhow::bail!("同步失败");
    assert!(create().execute(&Transforms, &mut w, &mut reject).is_err());
    assert!(!w.contains_resource::<Visibility>());
    assert_eq!(w.query::<&Node>().iter(&w).count(), 2);
    let created = create().execute(&Transforms, &mut w, &mut |w, change| {
        assert!(matches!(change, SceneChange::Inserted(_)));
        assert_eq!(hit(w), Some(far));
        Ok((1, false))
    })?;
    let id = created.created.unwrap();
    assert_eq!(created.update, (1, false));
    assert_eq!(Transforms.transform_row(&w, id).unwrap().kind, "clip");
    let world = w.id();
    let toggle = |enabled| {
        Edit {
            enabled: Some(enabled),
            ..Default::default()
        }
        .on(Target::Local(world, id))
    };
    let mut sync = |_: &mut World, change| {
        assert!(matches!(change, SceneChange::Clip(e) if e == id));
        Ok((1, false))
    };
    let snapshot = w.resource::<Visibility>().clone();
    assert!(toggle(false).run(&Transforms, &mut w, &mut reject).is_err());
    assert!(snapshot.same_snapshot(w.resource::<Visibility>()));
    assert_eq!(hit(&mut w), Some(far));
    let queued = toggle(false);
    // 后排的开关只改 enabled，须保留先到达的面和名单。
    let bound = Edit {
        upper: Some([None, None, Some(-3.)]),
        ..Default::default()
    };
    bound
        .on(Target::Handle(id.to_bits().to_string()))
        .run(&Transforms, &mut w, &mut sync)?;
    queued.run(&Transforms, &mut w, &mut sync)?;
    assert_eq!(hit(&mut w), Some(near));
    assert_eq!(clip(&w, id).unwrap().shape.bounds().1[2], Some(-3.));
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(hit(&mut w), Some(far));
    assert_eq!(
        toggle(true).run(&Transforms, &mut w, &mut reject)?,
        (0, false)
    );
    let bad = Edit {
        filter: Some(Targets {
            include: Some(handles(&[id])),
            ..Default::default()
        }),
        ..Default::default()
    }
    .on(Target::Local(world, id));
    assert!(bad.validate(&Transforms, &w).is_err());
    assert!(bad.run(&Transforms, &mut w, &mut sync).is_err());
    Transforms.replay_with(&mut w, true, ok)?;
    assert_eq!(hit(&mut w), Some(near));
    for _ in 0..3 {
        Transforms.replay_with(&mut w, false, ok)?;
    }
    assert!(toggle(true).validate(&Transforms, &w).is_err());
    assert!(!w.contains_resource::<Visibility>());
    Transforms.replay_with(&mut w, true, ok)?;
    assert_eq!(hit(&mut w), Some(far));
    assert_eq!(
        Targets::snapshot(&clip(&w, id).unwrap().filter).exclude,
        handles(&[far])
    );
    Ok(())
}

#[test]
fn fit_branch_reads_only_current_children_without_binding_filter() -> Result<()> {
    use crate::transforms::{clip_edit::fit_branch, operation::Target};
    let (mut w, near, far) = setup();
    let root = Transforms.group(&mut w, None, "根")?;
    let child = Transforms.group(&mut w, Some(root), "组合")?;
    Transforms.reparent(&mut w, near, Some(child))?;
    let document = w.id();
    let make = || {
        fit_branch(
            "取尺寸".into(),
            Target::Local(document, root),
            Default::default(),
            None,
        )
    };
    let outcome = make().execute(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?;
    let id = outcome.created.unwrap();
    let node = w.get::<Node>(id).unwrap();
    assert!(node.parent.is_none());
    let original = node.global;
    assert_eq!(original.w_axis.truncate(), Vec3::new(0., 0., -2.));
    let config = clip(&w, id).unwrap();
    assert!(config.filter.include.is_none() && config.filter.exclude.is_empty());
    assert!(config.shape.bounds().1[2].unwrap() < 0.1);
    Transforms.reparent(&mut w, far, Some(root))?;
    let next = make()
        .execute(&Transforms, &mut w, &mut |_, _| Ok((0, false)))?
        .created
        .unwrap();
    assert_eq!(w.get::<Node>(next).unwrap().global.w_axis.z, -3.);
    assert_eq!(w.get::<Node>(id).unwrap().global, original);
    assert!(make().validate(&Transforms, &World::new()).is_err());
    Transforms.delete_branch(&mut w, root, |_, _| Ok(()))?;
    assert!(
        make()
            .execute(&Transforms, &mut w, &mut |_, _| unreachable!())
            .is_err()
    );
    assert!(clip(&w, id).is_some());
    Ok(())
}

#[test]
fn fit_scene_wraps_flat_instances_with_positive_thickness() -> Result<()> {
    use crate::transforms::clip_edit::fit_scene;

    let (mut w, _, _) = setup();
    let outcome = fit_scene("自动范围".into()).execute(&Transforms, &mut w, &mut |_, change| {
        assert!(matches!(change, SceneChange::Inserted(_)));
        Ok((1, false))
    })?;
    let id = outcome.created.unwrap();
    let (lower, upper) = clip(&w, id).unwrap().shape.bounds();
    assert!(lower.iter().all(Option::is_some));
    assert!(upper.iter().all(Option::is_some));
    assert!(
        lower
            .iter()
            .zip(upper.iter())
            .all(|(lo, hi)| lo.unwrap() < hi.unwrap())
    );
    assert!(lower[2].unwrap() < 0. && upper[2].unwrap() > 0.);
    assert_eq!(
        w.get::<Node>(id).unwrap().global.w_axis.truncate(),
        Vec3::new(0., 0., -3.)
    );

    let empty = fit_scene("空场景".into())
        .execute(&Transforms, &mut World::new(), &mut |_, _| Ok((1, false)));
    assert!(empty.is_err());
    Ok(())
}

#[test]
fn deleting_clip_branch_removes_and_restores_visibility() -> Result<()> {
    let (mut w, near, far) = setup();
    let parent = Transforms.group(&mut w, None, "裁剪框组")?;
    let config = only(near);
    let (frame, ()) =
        Transforms.create_clip(&mut w, "裁剪框", Mat4::IDENTITY, config.clone(), ok)?;
    Transforms.reparent(&mut w, frame, Some(parent))?;
    let before_delete = w.resource::<Visibility>().clone();
    assert_eq!(before_delete.boxes().len(), 1);
    assert_eq!(hit(&mut w), Some(far));

    // 失败删除须保留分支、活动框与原有快照；随后成功删除应移除最后一个框。
    assert!(Transforms.delete_branch(&mut w, parent, reject).is_err());
    assert!(w.get::<Node>(frame).is_some());
    assert_eq!(clip(&w, frame), Some(&config));
    assert!(before_delete.same_snapshot(w.resource::<Visibility>()));
    Transforms.delete_branch(&mut w, parent, ok)?;
    assert!(clip(&w, frame).is_none());
    assert!(!w.contains_resource::<Visibility>());
    assert_eq!(hit(&mut w), Some(near));

    // 撤销复活分支后再恢复框；重做恢复空快照，且失败重做不得发布中间状态。
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(clip(&w, frame), Some(&config));
    assert_eq!(w.resource::<Visibility>().boxes().len(), 1);
    assert_eq!(hit(&mut w), Some(far));
    let before_failed_redo = w.resource::<Visibility>().clone();
    assert!(Transforms.replay_with(&mut w, true, reject).is_err());
    assert_eq!(clip(&w, frame), Some(&config));
    assert!(before_failed_redo.same_snapshot(w.resource::<Visibility>()));
    Transforms.replay_with(&mut w, true, ok)?;
    assert!(clip(&w, frame).is_none());
    assert!(!w.contains_resource::<Visibility>());
    Ok(())
}

#[test]
fn parent_drag_rejects_singular_frame_and_rolls_back_sync() -> Result<()> {
    let (mut w, near, far) = setup();
    let parent = Transforms.group(&mut w, None, "剖切组")?;
    let (id, ()) = Transforms.create_clip(&mut w, "剖切", Mat4::IDENTITY, only(near), ok)?;
    let first = w.resource::<Visibility>().clone();
    Transforms.reparent(&mut w, id, Some(parent))?;
    Transforms.begin(&mut w, far)?;
    Transforms.translate_to(&mut w, Vec3::NEG_Z * 6.)?;
    Transforms.cancel(&mut w)?;
    assert!(first.same_snapshot(w.resource::<Visibility>()));
    Transforms.begin(&mut w, parent)?;
    assert!(
        Transforms
            .preview(&mut w, Mat4::from_scale(Vec3::new(1., 1., 0.)))
            .is_err()
    );
    assert_eq!(w.get::<Node>(parent).unwrap().local, Mat4::IDENTITY);
    assert_eq!(w.get::<Node>(id).unwrap().global, Mat4::IDENTITY);
    assert!(first.same_snapshot(w.resource::<Visibility>()));
    let shift = Vec3::Z * 4.;
    Transforms.translate_to(&mut w, shift)?;
    assert_eq!(hit(&mut w), Some(near));
    assert!(!first.contains(near, -Vec3::Z * 2.));
    Transforms.cancel(&mut w)?;
    assert_eq!(hit(&mut w), Some(far));
    let mut calls = 0;
    let rejected = Transforms.world_batch(
        &mut w,
        &[parent, id],
        Mat4::from_translation(shift),
        |w, _| {
            calls += 1;
            assert_eq!(
                w.resource::<Visibility>().contains(near, -Vec3::Z * 2.),
                calls == 1
            );
            ensure!(calls > 1, "同步失败");
            Ok(())
        },
    );
    assert!(rejected.is_err());
    assert_eq!(calls, 2);
    assert_eq!(hit(&mut w), Some(far));
    Transforms.world_batch(
        &mut w,
        &[parent, id],
        Mat4::from_translation(shift),
        |_, _| Ok(()),
    )?;
    assert_eq!(hit(&mut w), Some(near));
    Transforms.undo(&mut w)?;
    assert_eq!(hit(&mut w), Some(far));
    let snapshot = w.resource::<Visibility>().clone();
    assert!(Transforms.delete_branch(&mut w, parent, reject).is_err());
    assert!(snapshot.same_snapshot(w.resource::<Visibility>()));
    Transforms.redo(&mut w)?;
    Transforms.undo(&mut w)?;
    Transforms.delete_branch(&mut w, parent, ok)?;
    assert_eq!(hit(&mut w), Some(near));
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(hit(&mut w), Some(far));
    // 同一操作同时移除框与其目标是合法的，恢复后引用仍有效。
    Transforms.reparent(&mut w, near, Some(parent))?;
    Transforms.delete_branch(&mut w, parent, ok)?;
    assert!(!w.contains_resource::<Visibility>());
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(hit(&mut w), Some(far));
    let before_delete = clip(&w, id).unwrap().clone();
    let mut off = before_delete.clone();
    off.enabled = false;
    Transforms.configure_clip(&mut w, id, off.clone(), ok)?;
    let group = Transforms.group(&mut w, None, "停放目标组")?;
    Transforms.reparent(&mut w, near, Some(group))?;
    Transforms.reparent(&mut w, far, Some(group))?;
    let exclude = Clip {
        shape: ClipVolume::behind(5.),
        filter: Arc::new(Filter {
            exclude: [near].into(),
            ..Default::default()
        }),
        enabled: true,
    };
    let (exclude_frame, ()) =
        Transforms.create_clip(&mut w, "排除框", Mat4::IDENTITY, exclude.clone(), ok)?;
    let snapshot = w.resource::<Visibility>().clone();
    assert!(Transforms.delete_branch(&mut w, group, reject).is_err());
    assert_eq!(clip(&w, id), Some(&off));
    assert_eq!(clip(&w, exclude_frame), Some(&exclude));
    assert!(snapshot.same_snapshot(w.resource::<Visibility>()));
    Transforms.delete_branch(&mut w, group, ok)?;
    let empty = clip(&w, id).unwrap();
    assert_eq!(empty.filter.include, Some(Default::default()));
    assert!(!empty.enabled);
    assert!(clip(&w, exclude_frame).unwrap().filter.exclude.is_empty());
    Transforms.replay_with(&mut w, false, ok)?;
    let mut restored = before_delete;
    restored.enabled = false;
    assert_eq!(clip(&w, id), Some(&restored));
    assert_eq!(
        clip(&w, exclude_frame).unwrap().filter.exclude,
        [near].into()
    );
    Transforms.replay_with(&mut w, true, ok)?;
    assert_eq!(
        clip(&w, id).unwrap().filter.include,
        Some(Default::default())
    );
    Transforms.replay_with(&mut w, false, ok)?;
    assert_eq!(clip(&w, id), Some(&restored));
    Ok(())
}
