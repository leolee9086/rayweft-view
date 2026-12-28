use super::*;

#[test]
fn exposure_uses_the_same_descriptor_for_open_and_live_updates() {
    let physical = Exposure {
        mode: ExposureMode::Physical,
        aperture: 2.,
        shutter_seconds: 0.25,
        iso: 400.,
        ..Default::default()
    };
    assert_eq!(meter(Exposure::default()).start(), 1.);
    assert_eq!(meter(physical), Meter::Manual { ev100: 2. });
    assert_eq!(
        meter(Exposure {
            shutter_seconds: 0.5,
            ..physical
        })
        .start(),
        2. * meter(physical).start()
    );
    let auto = meter(Exposure {
        mode: ExposureMode::Auto,
        compensation: 1.,
        ..physical
    });
    assert_eq!(
        auto,
        Meter::Auto {
            compensation: 1.,
            min_ev100: -10.,
            max_ev100: 20.
        }
    );
}

#[test]
fn photometric_node_motion() -> Result<()> {
    use crate::transforms::Transforms;
    use glam::Mat4;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("rig.json");
    std::fs::write(
        dir.path().join("wall.ies"),
        "IESNA:LM-63-2002\nTILT=NONE\n1 1000 1 3 3 1 2 0 0 0\n1 1 10\n0 90 180\n0 90 180\n100 25 0 100 50 0 100 75 0\n",
    )?;
    std::fs::write(
        &path,
        json!({"graph":[{"type":"PhotometricLight","profile":"wall.ies","translation":[1,2,3]}]})
            .to_string(),
    )?;
    let rig = crate::light_rig::Rig::open(&path, dir.path())?;
    let mut render = World::default();
    let ids = rig.install_with_ids(&mut render)?;
    let mut w = bevy_ecs::world::World::new();
    bind_lights(&mut w, &render, &ids)?;
    let e = w
        .query_filtered::<bevy_ecs::entity::Entity, bevy_ecs::prelude::With<RigLight>>()
        .single(&w)?;
    let bindings = crate::native::InstanceBindings {
        world: w.id(),
        objects: Default::default(),
    };
    // 初始灯具还没有显式矩阵，原样重放不能打断采样。
    assert_eq!(
        bindings.stage(&w, &[e], &mut render)?,
        StagedTransforms::default()
    );
    let t = Transforms;
    t.begin(&mut w, e)?;
    let m = Mat4::from_rotation_translation(Quat::from_rotation_y(1.), Vec3::X);
    let changed = t.preview(&mut w, m)?;
    t.commit(&mut w)?;
    let moved = bindings.stage(&w, &changed, &mut render)?;
    assert_eq!(moved.updated, 1);
    assert!(moved.light_moved);
    assert_eq!(
        bindings.stage(&w, &[e, e], &mut render)?,
        StagedTransforms::default()
    );
    let obj = &render.objects[&ids[0].0];
    assert!(matches!(
        &obj.kind,
        Kind::Light(threert_render::desc::Light::Photometric { .. })
    ));
    assert_eq!(obj.matrix, Some(m));
    let mut fresh = World::default();
    let fresh_ids = rig.install_with_ids(&mut fresh)?;
    let restore = bind_lights(&mut w, &fresh, &fresh_ids)?;
    assert_eq!(restore, vec![e]);
    assert!(bindings.stage(&w, &restore, &mut fresh)?.light_moved);
    assert_eq!(fresh.objects[&ids[0].0].matrix, Some(m));
    assert!(bind_lights(&mut w, &fresh, &fresh_ids)?.is_empty());
    let changed = t.undo(&mut w)?;
    assert!(bindings.stage(&w, &changed, &mut render)?.light_moved);
    assert_eq!(render.objects[&ids[0].0].position, Vec3::new(1., 2., 3.));
    Ok(())
}

#[test]
fn native_preview_reuses_rt_pixels() -> Result<()> {
    let image = crate::texture::Texture::new(image::RgbaImage::new(2, 1))?;
    let (_, rt) = threert_render::scene::texture_image(&shared_texture(&image), Path::new(""))?;
    assert!(std::sync::Arc::ptr_eq(image.pixels(), &rt));
    Ok(())
}

#[test]
fn rejected_light_restores_render_table_and_document() -> Result<()> {
    use crate::transforms::{Transforms, lights::Edit};
    let src = threert_render::desc::Light::Point {
        color: [0.8, 0.5, 0.2],
        intensity: 100.,
        cast_shadow: true,
        radius: 0.,
        range: 0.,
        volumetric_scattering: 0.3,
        specular_scale: 0.8,
    };
    let mut render = World::default();
    render.set_object(
        7,
        "补光".into(),
        None,
        Kind::Light(src.clone()),
        true,
        false,
    )?;
    let mut w = bevy_ecs::world::World::new();
    let id = Transforms.group(&mut w, None, "补光")?;
    w.entity_mut(id).insert(Lamp::new(&src));
    let mut submitted = Vec::new();
    let err = Transforms
        .edit_light(&mut w, id, Edit::Exposure { stops: 1. }, |w, id| {
            let lamp = w.get::<Lamp>(id).unwrap();
            let rebuilt = commit_light(&mut render, 7, lamp, |world| {
                let Kind::Light(threert_render::desc::Light::Point { intensity, .. }) =
                    &world.objects[&7].kind
                else {
                    panic!("应保留点光源类型")
                };
                submitted.push(*intensity);
                if submitted.len() == 1 {
                    anyhow::bail!("后端拒绝")
                }
                Ok(false)
            })?;
            Ok((1, rebuilt))
        })
        .unwrap_err();
    assert_eq!(err.to_string(), "后端拒绝");
    assert_eq!(submitted, [200., 100.]);
    assert!(!w.get::<Lamp>(id).unwrap().changed());
    Ok(())
}
