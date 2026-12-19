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
#[test]
fn lamp_history_and_failure() -> Result<()> {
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
