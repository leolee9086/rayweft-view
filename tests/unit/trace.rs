use super::*;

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
        revision: 0,
        world: w.id(),
        ancestors: Default::default(),
        objects: Default::default(),
    };
    let t = Transforms;
    t.begin(&mut w, e)?;
    let m = Mat4::from_rotation_translation(Quat::from_rotation_y(1.), Vec3::X);
    let changed = t.preview(&mut w, m)?;
    t.commit(&mut w)?;
    assert_eq!(bindings.stage(&w, &changed, &mut render)?, 1);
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
    bindings.stage(&w, &restore, &mut fresh)?;
    assert_eq!(fresh.objects[&ids[0].0].matrix, Some(m));
    assert!(bind_lights(&mut w, &fresh, &fresh_ids)?.is_empty());
    let changed = t.undo(&mut w)?;
    bindings.stage(&w, &changed, &mut render)?;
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
