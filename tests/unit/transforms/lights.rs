use super::*;
use crate::transforms::SceneChange;
#[test]
fn temperature_preserves_luminance() {
    for k in [1000., 2700., 4000., 6500., 9000., 15000.] {
        let [r, g, b] = blackbody(k);
        assert!((r * 0.2126729 + g * 0.7151522 + b * 0.072175 - 1.).abs() < 1e-5);
        assert!(r >= 0. && g >= 0. && b >= 0.);
        if k <= 2700. {
            assert!(r > b * 4.);
        }
        if k >= 9000. {
            assert!(b > r);
        }
    }
}

fn point_lamp() -> Result<(World, Entity, Light)> {
    let src = Light::Point {
        color: [0.8, 0.5, 0.2],
        intensity: 100.,
        cast_shadow: true,
        radius: 0.,
        range: 0.,
        volumetric_scattering: 0.3,
        specular_scale: 0.8,
    };
    let mut w = World::new();
    let id = Transforms.group(&mut w, None, "灯具")?;
    w.entity_mut(id).insert(Lamp::new(&src));
    Ok((w, id, src))
}

#[test]
fn lamp_history_and_failure() -> Result<()> {
    let (mut w, id, src) = point_lamp()?;
    let edit = Edit::Set(Patch {
        kelvin: Some(2700.),
        intensity: Some(200.),
        ..Default::default()
    });
    let err = |_: &mut World, _| anyhow::bail!("模拟拒绝更新");
    assert!(Transforms.edit_light(&mut w, id, edit, err).is_err());
    assert!(!w.get::<Lamp>(id).unwrap().changed());
    let ok = |_: &mut World, _| Ok((1, false));
    Transforms.edit_light(&mut w, id, edit, ok)?;
    assert_eq!(Transforms.edit_light(&mut w, id, edit, ok)?, (0, false));
    assert!(
        Transforms
            .edit_light(
                &mut w,
                id,
                Edit::Set(Patch {
                    angular_diameter: Some(3.),
                    ..Default::default()
                }),
                ok
            )
            .is_err()
    );
    assert!(
        Transforms
            .replay_with(&mut w, false, |_, _| Err::<(), _>(anyhow::anyhow!(
                "拒绝撤销"
            )))
            .is_err()
    );
    let lamp = w.get::<Lamp>(id).unwrap();
    assert!(matches!(
        lamp.output(&src)?,
        Light::Point {
            intensity: 200.,
            specular_scale: 0.8,
            ..
        }
    ));
    let publish = |_: &mut World, s| {
        assert!(matches!(s,SceneChange::Light(e) if e==id));
        Ok(())
    };
    Transforms.replay_with(&mut w, false, publish)?;
    assert!(!w.get::<Lamp>(id).unwrap().changed());
    Transforms.replay_with(&mut w, true, publish)?;
    assert_eq!(w.get::<Lamp>(id).unwrap().values().kelvin, Some(2700.));
    Transforms.edit_light(&mut w, id, Edit::Reset, ok)?;
    assert!(!w.get::<Lamp>(id).unwrap().changed());
    Ok(())
}

#[test]
fn continuous_adjustment_merges_only_adjacent_successful_samples() -> Result<()> {
    use crate::transforms::operation::Target;
    let (mut w, id, src) = point_lamp()?;
    let other = Transforms.group(&mut w, None, "另一盏灯")?;
    w.entity_mut(other).insert(Lamp::new(&src));
    Transforms.invalidate_history(&mut w);
    let gesture = Adjustment::default();
    let world = w.id();
    let set = |g: &Adjustment, e, value| {
        g.set(
            Target::Local(world, e),
            Patch {
                intensity: Some(value),
                ..Default::default()
            },
        )
    };
    let state = |w: &World| [id, other].map(|e| w.get::<Lamp>(e).unwrap().values().intensity);
    let mut publish = |_: &mut World, change| {
        assert!(matches!(change, SceneChange::Light(_)));
        Ok((1, false))
    };
    // 拖回起点不能在历史中留下空记录。
    for v in [120., 110., 100.] {
        set(&gesture, id, v).run(&Transforms, &mut w, &mut publish)?;
    }
    assert!(w.resource::<History>().undo.is_empty());
    set(&gesture, id, 101.).run(&Transforms, &mut w, &mut publish)?;
    assert!(
        set(&gesture, id, 110.)
            .run(&Transforms, &mut w, &mut |w, _| {
                assert_eq!(state(w), [110., 100.]);
                anyhow::bail!("拒绝中间帧")
            })
            .is_err()
    );
    assert_eq!(state(&w), [101., 100.]);
    set(&gesture, id, 102.).run(&Transforms, &mut w, &mut publish)?;
    set(&gesture, other, 210.).run(&Transforms, &mut w, &mut publish)?;
    set(&gesture, id, 103.).run(&Transforms, &mut w, &mut publish)?;
    set(&Adjustment::default(), id, 104.).run(&Transforms, &mut w, &mut publish)?;
    for expected in [[103., 210.], [102., 210.], [102., 100.], [100., 100.]] {
        Transforms.replay_with(&mut w, false, &mut publish)?;
        assert_eq!(state(&w), expected);
    }
    assert!(w.resource::<History>().undo.is_empty());
    Transforms.replay_with(&mut w, true, &mut publish)?;
    assert_eq!(state(&w), [102., 100.]);
    // 剩余重做分支挡住旧手势，第一次成功的新编辑才截断它。
    set(&gesture, id, 111.).run(&Transforms, &mut w, &mut publish)?;
    assert!(w.resource::<History>().redo.is_empty());
    Transforms.replay_with(&mut w, false, &mut publish)?;
    assert_eq!(state(&w), [102., 100.]);
    Ok(())
}

#[test]
fn exposure_interleaves_with_poses_and_preserves_redo_on_failure() -> Result<()> {
    use crate::transforms::operation::Target;
    let (mut w, id, _) = point_lamp()?;
    let remote = || Target::Handle(id.to_bits().to_string());
    let local = Target::Local(w.id(), id);
    let mut publish = |_: &mut World, change| {
        assert!(matches!(change, SceneChange::Light(e) if e == id));
        Ok((1, false))
    };
    let state = |w: &World| {
        let v = Snapshot::read(w, id).unwrap();
        assert_eq!(v.initial.intensity, 100.);
        assert_eq!(v.unit, "cd");
        (
            v.values.intensity,
            w.get::<Node>(id).unwrap().global.w_axis.x,
        )
    };
    // 操作入队时还没有加倍。执行时必须以当时的强度为准，不能覆盖前一个编辑。
    let down = Edit::Exposure { stops: -1. }.on(remote());
    Edit::Exposure { stops: 1. }
        .on(local)
        .run(&Transforms, &mut w, &mut publish)?;
    let delta = glam::Mat4::from_translation(glam::Vec3::X);
    Transforms.world_batch(&mut w, &[id], delta, |_, _| Ok(()))?;
    down.run(&Transforms, &mut w, &mut publish)?;
    assert_eq!(state(&w), (100., 1.));
    Transforms.replay_with(&mut w, false, &mut publish)?;
    assert_eq!(state(&w), (200., 1.));
    let reject = Edit::Exposure { stops: 2. }.on(remote());
    assert!(
        reject
            .run(&Transforms, &mut w, &mut |w, _| {
                assert_eq!(state(w), (800., 1.));
                anyhow::bail!("同步失败")
            })
            .is_err()
    );
    assert_eq!(state(&w), (200., 1.));
    let pose = |_: &mut World, change| {
        assert!(matches!(change, SceneChange::Poses(ids) if ids == [id]));
        Ok(())
    };
    Transforms.replay_with(&mut w, false, pose)?;
    assert_eq!(state(&w), (200., 0.));
    Transforms.replay_with(&mut w, false, &mut publish)?;
    assert_eq!(state(&w), (100., 0.));
    Transforms.replay_with(&mut w, true, &mut publish)?;
    Transforms.replay_with(&mut w, true, pose)?;
    // 重做发布失败也必须把光强和栈顶一起放回，下一次才能重新发布。
    assert!(
        Transforms
            .replay_with(&mut w, true, |_, _| Err::<(), _>(anyhow::anyhow!(
                "拒绝重做"
            )))
            .is_err()
    );
    assert_eq!(state(&w), (200., 1.));
    Transforms.replay_with(&mut w, true, &mut publish)?;
    assert_eq!(state(&w), (100., 1.));
    Ok(())
}

#[test]
fn exposure_range_and_noop_do_not_publish() -> Result<()> {
    let (mut w, id, _) = point_lamp()?;
    let never = |_: &mut World, _| panic!("无效或没有变化的操作不发同步");
    for stops in [f32::NAN, f32::INFINITY, -200., 130.] {
        assert!(
            Transforms
                .edit_light(&mut w, id, Edit::Exposure { stops }, never)
                .is_err()
        );
    }
    assert_eq!(
        Transforms.edit_light(&mut w, id, Edit::Exposure { stops: 0. }, never)?,
        (0, false)
    );
    let ok = |_: &mut World, _| Ok((1, false));
    let set = |value| {
        Edit::Set(Patch {
            intensity: Some(value),
            ..Default::default()
        })
    };
    Transforms.edit_light(&mut w, id, set(0.), ok)?;
    assert_eq!(
        Transforms.edit_light(&mut w, id, Edit::Exposure { stops: 1. }, never)?,
        (0, false)
    );
    Transforms.edit_light(&mut w, id, set(f32::MIN_POSITIVE), ok)?;
    Transforms.edit_light(&mut w, id, Edit::Exposure { stops: 128. }, ok)?;
    assert_eq!(Snapshot::read(&w, id).unwrap().values.intensity, 4.);
    let half: Edit = serde_json::from_str(r#"{"action":"exposure","stops":0.5}"#)?;
    Transforms.edit_light(&mut w, id, half, ok)?;
    assert_eq!(
        Snapshot::read(&w, id).unwrap().values.intensity,
        4. * std::f32::consts::SQRT_2
    );
    Ok(())
}

#[test]
fn operations_reject_stale_targets_before_dispatch() -> Result<()> {
    use crate::transforms::operation::{Operation, Target};
    let (mut w, id, _) = point_lamp()?;
    let (mut next, same_bits, _) = point_lamp()?;
    assert_eq!(id, same_bits);
    let local = || {
        Operation::new(Target::Local(w.id(), id), |_, _, _, _| {
            panic!("旧面板不得执行")
        })
    };
    let mut never = |_: &mut World, _| panic!("不应发布");
    assert!(local().validate(&Transforms, &next).is_err());
    assert!(local().run(&Transforms, &mut next, &mut never).is_err());
    let deleted = local();
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert!(deleted.validate(&Transforms, &w).is_err());
    assert!(deleted.run(&Transforms, &mut w, &mut never).is_err());
    Ok(())
}
