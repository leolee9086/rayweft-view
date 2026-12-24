use super::*;
use crate::transforms::SceneChange;

#[path = "section_caps.rs"]
mod caps;

fn pattern(name: &str) -> Result<Arc<Pattern>> {
    Ok(Pattern::parse(&format!("*{name}\n0,0,0.125,0,0.25"), None, Some(1.))?.into())
}

fn mount(doc: &mut Document) -> Result<Entity> {
    let config = Clip {
        enabled: true,
        filter: Arc::default(),
        shape: ClipVolume::new([None, None, Some(0.)], [None, None, Some(0.75)])?,
    };
    Ok(Transforms
        .create_clip(&mut doc.world, "重名", Mat4::IDENTITY, config, |_, _| {
            Ok(())
        })?
        .0)
}

fn replay(doc: &mut Document, redo: bool) -> Result<()> {
    Transforms.replay_with(&mut doc.world, redo, |_, _| Ok(()))
}

fn svg(doc: &mut Document) -> Result<Vec<u8>> {
    let mut out = vec![];
    doc.section(None, FACE)?.write_svg(&mut out)?;
    Ok(out)
}

#[test]
fn section_preflight_charges_the_whole_sheet_but_excludes_the_replaced_pattern() -> Result<()> {
    let mut doc = document();
    let a = spawn(&mut doc, Geometry(walls(1.).into()), Mat4::IDENTITY);
    spawn(
        &mut doc,
        Geometry(walls(1.).into()),
        Mat4::from_translation(Vec3::X * 3.),
    );
    mount(&mut doc)?;
    // 每块约 57 万笔，单块合法，两块一起超限。预检不应分配 SVG 字符串。
    let dense = Arc::new(Pattern::parse("*密\n0,0,0,0,0.0000035", None, Some(1.))?);
    let apply = |d: &mut Document, x| {
        d.edit_section(None, FACE, [x, 0.], Some(dense.clone()), |_, _| Ok(()))
    };
    Transforms.begin(&mut doc.world, a)?;
    assert!(apply(&mut doc, 0.).is_err());
    Transforms.cancel(&mut doc.world)?;
    assert!(apply(&mut doc, 0.)?.is_some());
    assert!(apply(&mut doc, 0.5)?.is_none());
    assert!(
        apply(&mut doc, 3.)
            .unwrap_err()
            .to_string()
            .contains("过密")
    );
    assert_eq!(doc.section(None, FACE)?.fills.len(), 1);
    replay(&mut doc, false)?;
    assert!(doc.section(None, FACE)?.fills.is_empty());
    Ok(())
}

#[test]
fn section_picture_follows_instance_in_sheet_space_and_tiles_all_regions_once() -> Result<()> {
    let mut doc = document();
    let mesh = Geometry(walls(1.).into());
    let host = spawn(&mut doc, mesh.clone(), Mat4::IDENTITY);
    spawn(&mut doc, mesh, Mat4::from_translation(Vec3::X * -4.));
    mount(&mut doc)?;
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(4, 2, image::Rgba([128, 30, 50, 128]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    let ink = Arc::new(Pattern::image(&png, 1.)?);
    let mut out = vec![];
    let report = doc
        .section(None, FACE)?
        .write_pattern_svg(&mut out, &ink, None)?;
    assert_eq!(report.hatch.unwrap().regions, 2);
    let all = String::from_utf8(out)?;
    assert_eq!(all.matches("data:image/png").count(), 1);
    assert_eq!(all.matches("url(#tile-1)").count(), 2);
    doc.edit_section(None, FACE, [0., 0.], Some(ink), |_, _| Ok(()))?;
    doc.edit_section(
        None,
        FACE,
        [-4., 0.],
        Some(pattern("另一个实例")?),
        |_, _| Ok(()),
    )?;
    let initial = svg(&mut doc)?;
    // 固定左边和顶部，让图片所在实例向右下平移。图片原点要一起移动，另一个实例的线不动。
    Transforms.world_batch(
        &mut doc.world,
        &[host],
        Mat4::from_translation(Vec3::new(0.25, 0.125, 0.)),
        |_, _| Ok(()),
    )?;
    let mut data = vec![];
    let stats = doc.section(None, FACE)?.write_svg(&mut data)?;
    let xml = String::from_utf8(data)?;
    assert!(xml.contains(r#"patternTransform="translate(0.25 0.125)""#));
    assert_eq!(stats.fills.len(), 2);
    assert!(
        stats
            .fills
            .iter()
            .any(|f| f.image_px == Some([4, 2]) && f.at_m == Some([0.25, -0.125]))
    );
    assert!(
        stats
            .fills
            .iter()
            .any(|f| f.name == "另一个实例" && f.strokes > 0)
    );
    replay(&mut doc, false)?;
    assert_eq!(svg(&mut doc)?, initial);
    Ok(())
}

#[test]
fn section_anchors_ignore_other_boxes_slots_and_lenses() -> Result<()> {
    let mut doc = document();
    spawn(&mut doc, Geometry(walls(2.).into()), Mat4::IDENTITY);
    mount(&mut doc)?;
    mount(&mut doc)?;
    let rows = clips::choices(&mut doc.world);
    let mut select = |i: usize| -> Result<()> {
        let only = ClipSet::only(&doc.world, vec![rows[i].0])?;
        clips::select(&mut doc.world, only)?;
        let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.);
        doc.views_mut().remember(cam, 1.)?;
        doc.views_mut().remember(cam.with_vertical_fov(31.)?, 2.)?;
        Ok(())
    };
    select(1)?;
    select(0)?;
    clips::select(&mut doc.world, ClipSet::default())?;
    let snapshot = doc.shot_visibility(None)?.unwrap();
    let at = [0.125, -0.625];
    let ink = pattern("甲")?;
    doc.edit_section(Some(1), FACE, at, Some(ink.clone()), |_, change| {
        assert!(matches!(change, SceneChange::Drawing(id) if id == rows[1].0));
        Ok(())
    })?;
    assert!(snapshot.same_snapshot(&doc.shot_visibility(None)?.unwrap()));
    assert!(doc.section(None, FACE)?.fills.is_empty());
    assert!(doc.section(Some(3), FACE)?.fills.is_empty());
    assert!(
        doc.section(
            Some(1),
            Face {
                upper: true,
                ..FACE
            }
        )?
        .fills
        .is_empty()
    );
    let mut expected = vec![];
    doc.section(Some(1), FACE)?
        .write_pattern_svg(&mut expected, &ink, Some(at))?;
    for (shot, volume) in [(Some(1), 0), (Some(2), 0), (None, 1)] {
        let mut out = vec![];
        let report = doc
            .section(shot, Face { volume, ..FACE })?
            .write_svg(&mut out)?;
        assert_eq!(report.fills.len(), 1);
        assert_eq!(out, expected);
    }
    Ok(())
}

#[test]
fn section_moves_with_mirrored_parent_and_never_transfers_to_a_twin() -> Result<()> {
    let mut doc = document();
    let mesh = Geometry([walls(3.), walls(2.), walls(1.)].concat().into());
    let scale = Mat4::from_scale(Vec3::new(-2., 0.5, 1.));
    let parent = doc
        .world
        .spawn(Node {
            source_index: 3,
            local: scale,
            global: scale,
            parent: None,
        })
        .id();
    let a = spawn(&mut doc, mesh.clone(), scale);
    let b = spawn(
        &mut doc,
        mesh,
        Mat4::from_translation(Vec3::X * 20.) * scale,
    );
    let node = doc.world.get_mut::<Node>(a).unwrap().into_inner();
    node.parent = Some(parent);
    node.local = Mat4::IDENTITY;
    for id in [a, b] {
        doc.world.entity_mut(id).insert(Label("重名".into()));
    }
    let box_id = mount(&mut doc)?;
    doc.edit_section(None, FACE, [5., 0.], Some(pattern("方管")?), |_, _| Ok(()))?;
    doc.edit_section(None, FACE, [0., 0.], Some(pattern("岛")?), |_, _| Ok(()))?;
    let before = svg(&mut doc)?;
    let delta = Mat4::from_translation(Vec3::new(20., 0.0625, 0.));
    Transforms.world_batch(&mut doc.world, &[parent], delta, |_, _| Ok(()))?;
    let s = doc.section(None, FACE)?;
    assert!(s.region_at([25., 0.]).is_err());
    assert_eq!(s.fills.len(), 2);
    for (id, f) in &s.fills {
        assert_eq!(id.entity, a);
        assert_eq!(f.offset, DVec2::new(20., -0.0625));
        assert_eq!(
            f.at[0],
            if f.pattern.name() == "方管" {
                25.
            } else {
                20.
            }
        );
    }
    let mut cfg = clips::clip(&doc.world, box_id).unwrap().clone();
    Arc::make_mut(&mut cfg.filter).exclude.insert(a);
    Transforms.configure_clip(&mut doc.world, box_id, cfg, |_, _| Ok(()))?;
    let filtered = doc.section(None, FACE)?;
    assert_eq!(filtered.instances[0].entity, b);
    assert!(filtered.fills.is_empty());
    assert_eq!(filtered.dormant, 2);
    replay(&mut doc, false)?;
    Transforms.delete_branch(&mut doc.world, parent, |_, _| Ok(()))?;
    assert!(doc.section(None, FACE)?.fills.is_empty());
    replay(&mut doc, false)?;
    assert_eq!(doc.section(None, FACE)?.fills.len(), 2);
    replay(&mut doc, false)?;
    assert_eq!(svg(&mut doc)?, before);
    // 在同一宿主内锚点变成孔，另一个岛仍显示。两锚点后来并入同一区时两个都停用。
    doc.world
        .entity_mut(a)
        .insert(Geometry([walls(4.), walls(3.), walls(1.)].concat().into()));
    let hole = doc.section(None, FACE)?;
    assert_eq!(hole.dormant, 1);
    assert_eq!(hole.fills.values().next().unwrap().pattern.name(), "岛");
    doc.world.entity_mut(a).insert(Geometry(walls(4.).into()));
    assert_eq!(doc.section(None, FACE)?.dormant, 2);
    assert!(
        doc.edit_section(None, FACE, [0., 0.], None, |_, _| Ok(()))
            .is_err()
    );
    Ok(())
}

#[test]
fn section_history_is_atomic_and_the_preview_never_writes() -> Result<()> {
    let mut doc = document();
    spawn(
        &mut doc,
        Geometry([walls(2.), walls(1.)].concat().into()),
        Mat4::IDENTITY,
    );
    mount(&mut doc)?;
    let empty = svg(&mut doc)?;
    let p = [1.5, 0.];
    let mut highlighted = vec![];
    doc.section(None, FACE)?
        .write_highlight_svg(&mut highlighted, p)?;
    let highlight = String::from_utf8(highlighted)?;
    assert_eq!(highlight.matches("#ffbd45").count(), 1);
    assert_eq!(highlight.matches("Z ").count(), 2);
    assert_eq!(svg(&mut doc)?, empty);
    assert!(
        doc.section(None, FACE)?
            .write_highlight_svg(Vec::new(), [0., 0.])
            .is_err()
    );
    let edit =
        |d: &mut Document, name| d.edit_section(None, FACE, p, Some(pattern(name)?), |_, _| Ok(()));
    edit(&mut doc, "甲")?;
    let ink = svg(&mut doc)?;
    assert_ne!(ink, empty);
    doc.edit_section(None, FACE, [-1.5, 0.], Some(pattern("乙")?), |_, _| Ok(()))?;
    let states = |d: &mut Document| -> Result<String> {
        let s = d.section(None, FACE)?;
        assert_eq!(s.fills.len(), 1);
        let fill = s.fills.values().next().unwrap();
        assert_eq!(fill.at, p);
        Ok(fill.pattern.name().into())
    };
    assert_eq!(states(&mut doc)?, "乙");
    let fail = |_: &mut bevy_ecs::world::World, _: SceneChange| -> Result<()> {
        anyhow::bail!("拒绝发布")
    };
    assert!(Transforms.replay_with(&mut doc.world, false, fail).is_err());
    assert_eq!(states(&mut doc)?, "乙");
    replay(&mut doc, false)?;
    assert!(edit(&mut doc, "甲")?.is_none());
    assert!(doc.edit_section(None, FACE, p, None, fail).is_err());
    assert_eq!(states(&mut doc)?, "甲");
    replay(&mut doc, true)?;
    assert_eq!(states(&mut doc)?, "乙");
    doc.edit_section(None, FACE, p, None, |_, _| Ok(()))?;
    assert_eq!(svg(&mut doc)?, empty);
    replay(&mut doc, false)?;
    assert_eq!(states(&mut doc)?, "乙");
    replay(&mut doc, false)?;
    replay(&mut doc, false)?;
    assert_eq!(svg(&mut doc)?, empty);
    Ok(())
}
