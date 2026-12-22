use super::*;
use crate::{picking::Picking, scene::Primitive};
use glam::Vec3;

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
    assert!(Transforms.delete_branch(&mut w, near, ok).is_err());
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
    assert!(Transforms.delete_branch(&mut w, near, ok).is_err());
    Ok(())
}
