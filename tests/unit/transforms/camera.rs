use super::*;

fn scene() -> Result<(World, Entity, Orbit)> {
    let mut w = World::new();
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).with_pose(Vec3::Z * 4., Quat::IDENTITY, 4.)?;
    Transforms.attach_camera(&mut w, cam);
    let id = active_camera(&w).unwrap();
    Ok((w, id, cam))
}

#[test]
fn lens_gestures_are_separate_from_navigation_and_presets() -> Result<()> {
    let (mut w, id, original) = scene()?;
    let mut live = original;
    live.pan(6., 0., 240.);
    Transforms.navigation(&mut w, live)?;
    live.pan(4., 0., 240.);
    Transforms.navigation(&mut w, live)?;
    let panned = live;
    let local = w.get::<Node>(id).unwrap().local;
    for (vertical_fov, continuing) in [(35., false), (32., true), (21., false)] {
        Transforms.edit_camera(
            &mut w,
            CameraEdit::Lens {
                vertical_fov: Some(vertical_fov),
                focal_mm: None,
                near_clip: None,
                continuing,
            },
        )?;
        assert!(Transforms.pull_camera(&mut w, &mut live)?);
        assert_eq!(live.vertical_fov(), vertical_fov);
        assert_eq!(w.get::<Node>(id).unwrap().local, local);
    }
    assert!(!Transforms.edit_camera(&mut w, CameraEdit::Recall(live))?);
    for expected in [panned.with_vertical_fov(32.)?, panned, original] {
        let ids = Transforms.undo(&mut w)?;
        assert_eq!(ids.is_empty(), expected.eye() == panned.eye());
        assert!(Transforms.pull_camera(&mut w, &mut live)?);
        assert!(live == expected);
    }
    assert!(Transforms.undo(&mut w).is_err());
    Ok(())
}

#[test]
fn near_drag_only_changes_one_lens_field_and_one_undo_step() -> Result<()> {
    let (mut w, id, original) = scene()?;
    let node = w.get::<Node>(id).unwrap().local;
    let mut live = original;
    let edit = |focal_mm, near_clip, continuing| CameraEdit::Lens {
        vertical_fov: None,
        focal_mm,
        near_clip,
        continuing,
    };
    Transforms.edit_camera(&mut w, edit(Some(35.), None, false))?;
    let zoom = original.with_focal_mm(35.)?;
    for near in [1.2, 2.5] {
        // 即使第一帧误报 continuing，也不能吞掉前一次焦距拖动。
        Transforms.edit_camera(&mut w, edit(None, Some(near), true))?;
        assert!(Transforms.pull_camera(&mut w, &mut live)? && live == zoom.with_near_clip(near)?);
        assert_eq!(w.get::<Node>(id).unwrap().local, node);
    }
    assert!(
        Transforms
            .edit_camera(&mut w, edit(Some(50.), Some(-1.), false))
            .is_err()
    );
    assert!(!Transforms.pull_camera(&mut w, &mut live)?);
    assert!(Transforms.undo(&mut w)?.is_empty());
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live == zoom);
    assert!(Transforms.redo(&mut w)?.is_empty());
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live == zoom.with_near_clip(2.5)?);
    Transforms.undo(&mut w)?;
    Transforms.undo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live == original);
    Ok(())
}

#[test]
fn parented_recall_rolls_back_and_replays_the_whole_shot() -> Result<()> {
    let (mut w, id, mut live) = scene()?;
    let basis = Mat4::from_scale_rotation_translation(
        Vec3::new(2., 0.5, 3.),
        Quat::from_rotation_y(0.7),
        Vec3::X,
    );
    let parent = w
        .spawn(Node {
            source_index: 0,
            parent: None,
            local: basis,
            global: basis,
        })
        .id();
    Transforms.reparent(&mut w, id, Some(parent))?;
    Transforms.pull_camera(&mut w, &mut live)?;
    let old = live;
    let local = w.get::<Node>(id).unwrap().local;
    let shot =
        old.with_focal_mm(50.)?
            .with_pose(Vec3::new(2., 1., 5.), Quat::from_rotation_z(1.2), 9.)?;
    Transforms.edit_camera(&mut w, CameraEdit::Recall(shot))?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live == shot);
    let shot_local = w.get::<Node>(id).unwrap().local;
    assert!((basis * shot_local).abs_diff_eq(shot.world_matrix(), 2e-5));
    let mut calls = 0;
    let refused = Transforms.replay_with(&mut w, false, |w, _| {
        calls += 1;
        if calls == 1 {
            assert!(w.resource::<ViewCamera>().last == old);
            anyhow::bail!("拒绝第一次同步");
        }
        assert!(w.resource::<ViewCamera>().last == shot);
        Ok(())
    });
    assert!(refused.is_err());
    assert_eq!(calls, 2);
    assert_eq!(w.get::<Node>(id).unwrap().local, shot_local);
    assert!(!Transforms.pull_camera(&mut w, &mut live)?);
    Transforms.undo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live == old);
    assert_eq!(w.get::<Node>(id).unwrap().local, local);
    Transforms.redo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live == shot);
    assert_eq!(w.get::<Node>(id).unwrap().local, shot_local);
    // 即使眼点和方向不动，轨道中心变化也必须可撤销。
    let orbit = shot.with_pose(shot.eye(), shot.rotation(), 3.)?;
    Transforms.edit_camera(&mut w, CameraEdit::Recall(orbit))?;
    Transforms.pull_camera(&mut w, &mut live)?;
    assert_eq!(live.distance(), 3.);
    Transforms.undo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live == shot);
    Ok(())
}

#[test]
fn exposure_changes_are_undone_with_the_camera_and_restored_by_bookmarks() -> Result<()> {
    use crate::camera::{Exposure, ExposureMode};
    let (mut w, id, original) = scene()?;
    let mut live = original;
    let local = w.get::<Node>(id).unwrap().local;
    let auto = Exposure {
        mode: ExposureMode::Auto,
        ev100: 2.,
        compensation: 1.25,
        ..Exposure::default()
    };
    let physical = Exposure {
        mode: ExposureMode::Physical,
        aperture: 2.8,
        shutter_seconds: 1. / 60.,
        iso: 400.,
        ..Exposure::default()
    };
    // 只改曝光也进入相机历史，不改节点位姿。
    Transforms.edit_camera(&mut w, CameraEdit::Recall(original.with_exposure(auto)?))?;
    assert!(Transforms.pull_camera(&mut w, &mut live)?);
    assert_eq!(live.exposure(), auto);
    assert_eq!(w.get::<Node>(id).unwrap().local, local);
    Transforms.edit_camera(
        &mut w,
        CameraEdit::Recall(original.with_exposure(physical)?),
    )?;
    assert!(Transforms.pull_camera(&mut w, &mut live)?);
    assert_eq!(live.exposure(), physical);
    assert_eq!(w.get::<Node>(id).unwrap().local, local);
    // 书签同时带回位姿、镜头与曝光。
    let shot = crate::camera::Frame::capture(original.with_exposure(auto)?, 1.)?;
    Transforms.edit_camera(&mut w, CameraEdit::Bookmark(shot.clone()))?;
    assert!(Transforms.pull_camera(&mut w, &mut live)?);
    assert_eq!(live.exposure(), auto);
    assert!(shot.matches(live));
    // 逐次撤销/重做，曝光与位姿一起回到每一步。
    Transforms.undo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live.exposure() == physical);
    Transforms.undo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live.exposure() == auto);
    Transforms.undo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live.exposure() == original.exposure());
    assert!(live == original);
    assert!(!Transforms.pull_camera(&mut w, &mut live)?);
    Transforms.redo(&mut w)?;
    assert!(Transforms.pull_camera(&mut w, &mut live)? && live.exposure() == auto);
    // 记住当前机位也保存曝光。
    let before = crate::camera::Views::read(&w).shots().len();
    Transforms.edit_camera(
        &mut w,
        CameraEdit::Remember {
            camera: live,
            aspect: 1.5,
        },
    )?;
    let views = crate::camera::Views::read(&w);
    assert_eq!(views.shots().len(), before + 1);
    assert_eq!(views.shot(before + 1)?.exposure, auto);
    // 直接构造非法曝光会在 Orbit 入口被拒绝，不会进入活动相机或历史。
    assert!(
        original
            .with_exposure(Exposure {
                mode: ExposureMode::Physical,
                aperture: 0.,
                ..Exposure::default()
            })
            .is_err()
    );
    Ok(())
}
