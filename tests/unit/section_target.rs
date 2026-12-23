use super::*;

const SIZE: [u32; 2] = [800, 600];
const CENTRE: [f32; 2] = [400., 300.];
const TOP: Face = Face {
    upper: true,
    ..FACE
};

fn view(x: f32) -> Result<Orbit> {
    Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).look_at(Vec3::new(x, 0., 8.), Vec3::new(x, 0., 0.))
}

fn mount(doc: &mut Document, z: f32, ids: &[Entity]) -> Result<Entity> {
    let cfg = Clip {
        shape: plane(z, true)?,
        enabled: true,
        filter: Arc::new(Filter {
            include: Some(ids.iter().copied().collect()),
            exclude: Default::default(),
        }),
    };
    Ok(Transforms
        .create_clip(&mut doc.world, "剖面", Mat4::IDENTITY, cfg, |_, _| Ok(()))?
        .0)
}

fn ink() -> Result<Arc<Pattern>> {
    let lib = "\u{feff};%UNITS=M\n; *假图案\n *砖,示例 ; 注释\n0,0,0,0,0.1\n*错\n非数值";
    assert_eq!(Pattern::names(lib)?, ["砖", "错"]);
    assert!(Pattern::parse(lib, None, None).is_err());
    Ok(Pattern::parse(lib, Some("砖"), None)?.into())
}

#[test]
fn section_target_hole_island_lens_and_history() -> Result<()> {
    let mut doc = document();
    let host = spawn(
        &mut doc,
        Geometry([walls(3.), walls(2.), walls(0.6)].concat().into()),
        Mat4::IDENTITY,
    );
    mount(&mut doc, 0., &[host])?;
    let mut frozen = doc.drop_scene()?;
    assert!(frozen.pick(view(1.)?, SIZE, CENTRE).is_err());
    assert!(frozen.pick(view(2.)?, SIZE, CENTRE).is_err());
    assert!(
        frozen
            .pick(view(0.)?.with_near_clip(9.)?, SIZE, CENTRE)
            .is_err()
    );
    assert!(frozen.pick(view(0.)?, SIZE, [800., 0.]).is_err());
    let island = frozen.pick(view(0.)?, SIZE, CENTRE)?;
    let side = frozen.pick(view(2.5)?, SIZE, CENTRE)?;
    assert_eq!(island.region().len(), 1);
    assert_eq!(side.region().len(), 2);
    assert_ne!(side.at(), island.at());
    let turn = view(0.)?
        .look_at(Vec3::new(3., 2., 8.), Vec3::new(2.5, 0., 0.))?
        .with_vertical_fov(75.)?;
    let end = frozen.pick(turn, SIZE, CENTRE)?;
    assert!(end.same_region(&side));
    assert!(!end.same_region(&island));
    assert!((end.at()[0] - 2.5).abs() < 0.00001);
    assert!(doc.section(None, TOP)?.fills.is_empty());
    assert!(end.apply(frozen, &mut doc, Some(ink()?))?);
    let saved = doc.section(None, TOP)?;
    assert!(saved.fills.contains_key(&saved.region_at([2.5, 0.])?));
    Transforms.replay_with(&mut doc.world, false, |_, _| Ok(()))?;
    assert!(doc.section(None, TOP)?.fills.is_empty());
    Transforms.replay_with(&mut doc.world, true, |_, _| Ok(()))?;
    assert_eq!(doc.section(None, TOP)?.fills.len(), 1);
    Ok(())
}

#[test]
fn section_target_respects_distance_and_does_not_pierce_a_foreground_surface() -> Result<()> {
    let mut doc = document();
    let far = spawn(&mut doc, Geometry(walls(2.).into()), Mat4::IDENTITY);
    let close = spawn(
        &mut doc,
        Geometry([walls(2.), walls(1.)].concat().into()),
        Mat4::IDENTITY,
    );
    mount(&mut doc, 0., &[far])?;
    mount(&mut doc, 1., &[close])?;
    let mut scene = doc.drop_scene()?;
    assert_eq!(
        scene
            .pick(view(0.)?, SIZE, CENTRE)?
            .frame()
            .world([0.; 2])
            .z,
        0.
    );
    assert_eq!(
        scene
            .pick(view(1.5)?, SIZE, CENTRE)?
            .frame()
            .world([0.; 2])
            .z,
        1.
    );
    let blocker = primitive(vec![[-3., -3., 3.], [3., -3., 3.], [0., 3., 3.]]);
    spawn(&mut doc, Geometry(vec![blocker].into()), Mat4::IDENTITY);
    assert!(!scene.current(&mut doc));
    let mut scene = doc.drop_scene()?;
    assert!(
        scene
            .pick(view(0.)?, SIZE, CENTRE)
            .err()
            .unwrap()
            .to_string()
            .contains("前景")
    );
    assert!(
        scene
            .pick(view(0.)?.with_near_clip(6.)?, SIZE, CENTRE)
            .is_ok()
    );
    mount(&mut doc, 0., &[far])?;
    assert!(
        doc.drop_scene()?
            .pick(view(0.)?.with_near_clip(6.)?, SIZE, CENTRE)
            .err()
            .unwrap()
            .to_string()
            .contains("重合")
    );
    Ok(())
}

#[test]
fn section_target_rejects_stale_scene_and_foreign_results() -> Result<()> {
    let mut doc = document();
    let a = spawn(&mut doc, Geometry(walls(2.).into()), Mat4::IDENTITY);
    let b = spawn(&mut doc, Geometry(walls(2.).into()), Mat4::IDENTITY);
    let owner = mount(&mut doc, 0., &[a])?;
    let mut frozen = doc.drop_scene()?;
    let one = frozen.pick(view(0.)?, SIZE, CENTRE)?;
    let other = frozen.pick(view(0.)?, SIZE, CENTRE)?;
    assert!(
        other
            .apply(doc.drop_scene()?, &mut doc, Some(ink()?))
            .is_err()
    );
    doc.world.get_mut::<Node>(b).unwrap().global = Mat4::from_translation(Vec3::X);
    assert!(!frozen.current(&mut doc));
    doc.world.get_mut::<Node>(b).unwrap().global = Mat4::IDENTITY;
    let mut cfg = clips::clip(&doc.world, owner).unwrap().clone();
    cfg.filter = Arc::new(Filter {
        include: Some([b].into()),
        exclude: Default::default(),
    });
    Transforms.configure_clip(&mut doc.world, owner, cfg, |_, _| Ok(()))?;
    assert!(one.apply(frozen, &mut doc, Some(ink()?)).is_err());
    assert!(doc.section(None, TOP)?.fills.is_empty());
    let mut fresh = doc.drop_scene()?;
    let hit = fresh.pick(view(0.)?, SIZE, CENTRE)?;
    assert!(hit.apply(fresh, &mut doc, Some(ink()?))?);
    assert_eq!(
        doc.section(None, TOP)?.fills.keys().next().unwrap().entity,
        b
    );
    Ok(())
}
