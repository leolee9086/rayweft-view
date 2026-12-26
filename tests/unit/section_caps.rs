use super::*;
use crate::clipping::section::Caps;

#[path = "section_reuse.rs"]
mod reuse;

fn fixture() -> Result<(Document, Entity, Entity)> {
    let mut doc = document();
    let host = spawn(
        &mut doc,
        Geometry([walls(1.), walls(0.25)].concat().into()),
        Mat4::IDENTITY,
    );
    let mut face = primitive(vec![
        [-0.81, -0.5, -0.5],
        [-0.41, -0.5, -0.5],
        [-0.61, 0.5, -0.5],
    ]);
    face.color = [0., 1., 0., 1.];
    let front = spawn(&mut doc, Geometry(Arc::new([face])), Mat4::IDENTITY);
    let owner = mount(&mut doc)?;
    let mut cfg = clips::clip(&doc.world, owner).unwrap().clone();
    Arc::make_mut(&mut cfg.filter).exclude.insert(front);
    Transforms.configure_clip(&mut doc.world, owner, cfg, |_, _| Ok(()))?;
    let mut png = Vec::new();
    // 周期为 1 米，左半透明，右半红色。
    image::RgbaImage::from_fn(8, 8, |x, _| {
        if x < 4 {
            image::Rgba([0, 0, 0, 0])
        } else {
            image::Rgba([255, 0, 0, 255])
        }
    })
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    draw(&mut doc, [0.75, 0.], Arc::new(Pattern::image(&png, 1.)?))?;
    Ok((doc, host, front))
}

#[test]
fn caps_pick_host_but_not_hole_alpha_or_foreground() -> Result<()> {
    use crate::picking::Picking;
    let (mut doc, host, front) = fixture()?;
    let mut ray = |x, y| Picking.ray(&mut doc.world, Vec3::new(x, y, -2.), Vec3::Z);
    let hit = ray(0.75, 0.).unwrap();
    assert_eq!(hit.entity, host);
    assert_eq!(hit.normal, -Vec3::Z);
    assert_eq!(hit.distance, 2.);
    assert!(ray(-0.125, 0.).is_none()); // 孔中，即使图案本该不透明
    assert!(ray(0.375, 0.).is_none()); // 实区，图案透明
    assert_eq!(ray(-0.61, 0.).unwrap().entity, front);
    assert_eq!(ray(-0.28, 0.7).unwrap().entity, host);
    Ok(())
}

#[test]
#[ignore = "需要离屏显卡；无桌面窗口"]
fn caps_gpu_visibility_and_commit() -> Result<()> {
    use crate::{
        device::{self, Workload},
        preview::{CapLayer, Mesh, Preview, readback},
    };
    use wgpu as w;
    let (mut doc, _, _) = fixture()?;
    let gpu = device::open(Workload::Raster, None, |_| {})?;
    let (d, q) = (&gpu.device, &gpu.queue);
    let format = w::TextureFormat::Rgba8UnormSrgb;
    let preview = Preview::new(&device::pipelines(&gpu), q, format);
    let size = w::Extent3d {
        width: 256,
        height: 256,
        depth_or_array_layers: 1,
    };
    let target = d.create_texture(&w::TextureDescriptor {
        label: Some("截面离屏验收"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: w::TextureDimension::D2,
        format,
        usage: w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    reuse::bindings(
        &current(&doc)?,
        &preview,
        &Preview::new(&device::pipelines(&gpu), q, format),
        d,
        q,
    )?;
    let raster = doc.extract()?;
    let mut mesh = Mesh::from_snapshot(d, &raster)?;
    let mut layer = CapLayer::default();
    let mut render = |doc: &Document| -> Result<image::RgbaImage> {
        let scope = doc.world.get_resource::<Visibility>();
        mesh.sync_visibility(d, q, &preview, scope, |_| {})?;
        layer.sync(&doc.world, scope, &preview, d, q)?;
        let clip =
            Mat4::from_translation(Vec3::Z * 0.5) * Mat4::from_scale(Vec3::new(1., 1., -0.25));
        preview.update_camera(q, clip);
        let mut encoder = d.create_command_encoder(&Default::default());
        preview.draw_scene(
            &mut encoder,
            &target.create_view(&Default::default()),
            &Preview::depth(d, size),
            std::slice::from_ref(&mesh),
            layer.mesh(),
        );
        readback(d, q, encoder, &target)
    };
    let image = render(&doc)?;
    let bg = image[(112, 128)];
    assert_eq!(image[(176, 128)], bg);
    assert!(image[(224, 128)][0] > 185 && image[(224, 128)][1] == 0);
    assert!(image[(50, 128)][1] > 185 && image[(50, 128)][0] == 0);
    assert_eq!(image, render(&doc)?);
    replay(&mut doc, false)?;
    let bare = render(&doc)?;
    assert_eq!(bare[(224, 128)], bg);
    assert_eq!(bare[(50, 128)], image[(50, 128)]);
    replay(&mut doc, true)?;
    assert_eq!(image, render(&doc)?);
    draw(&mut doc, [0.75, 0.], reuse::blue(8)?)?;
    let swapped = render(&doc)?;
    for x in [176, 224] {
        assert!(swapped[(x, 128)][2] > 185 && swapped[(x, 128)][0] == 0);
    }
    assert_eq!(swapped[(112, 128)], bg);
    assert_eq!(swapped[(50, 128)], image[(50, 128)]);
    for (redo, expected) in [(false, &image), (true, &swapped)] {
        replay(&mut doc, redo)?;
        assert_eq!(&render(&doc)?, expected);
    }
    draw(&mut doc, [0.75, 0.], pattern("换成线")?)?;
    let pat = render(&doc)?;
    assert_eq!(pat[(112, 128)], bg);
    let lines = (0..256).filter(|&y| pat[(224, y)][0] < 130).count();
    assert!((8..=64).contains(&lines), "PAT 墨线像素 {lines}");
    assert!(pat[(224, 128)][1] > 150);
    assert_eq!(pat[(50, 128)], image[(50, 128)]);
    let mut recipe = rayweft_material_api::Recipe::default();
    recipe.settings.base = [0., 0., 1., 1.];
    doc.world.insert_resource(crate::archive::Contents {
        enabled: true,
        items: vec![(17, "蓝色".into(), recipe)],
    });
    doc.paint_section_face(None, FACE, 17, |_, _| Ok(()))?;
    let blue = render(&doc)?;
    assert!(blue[(224, 128)][2] > 185 && blue[(224, 128)][0] == 0);
    assert_eq!(blue[(112, 128)], bg);
    assert_eq!(blue[(50, 128)], image[(50, 128)]);
    doc.world.resource_mut::<crate::archive::Contents>().items[0]
        .2
        .settings
        .base = [1., 0., 0., 1.];
    let red = render(&doc)?;
    assert!(red[(224, 128)][0] > 185 && red[(224, 128)][2] == 0);
    println!(
        "256×256 封口图案、前景、透明、孔洞、静帧、历史及材质换色通过；单列 PAT 墨线像素 {lines}"
    );
    Ok(())
}

fn current(doc: &Document) -> Result<Caps> {
    doc.world.resource::<Visibility>().caps(&doc.world)
}

fn draw(doc: &mut Document, at: Point, pattern: Arc<Pattern>) -> Result<()> {
    doc.edit_section(None, FACE, at, Some(pattern), |_, _| Ok(()))?;
    Ok(())
}

fn square_area(cap: &Cap) -> f32 {
    let m = &cap.geometry.0[0];
    m.indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|tri| {
            let [a, b, c] = tri.map(|i| {
                cap.transform
                    .transform_point3(m.positions[i as usize].into())
            });
            let area = (b - a).cross(c - a).dot(cap.frame.outward.as_vec3()) * 0.5;
            assert!(area > 0., "封口朝向错误或退化");
            area
        })
        .sum()
}

#[test]
fn caps_preserve_holes_islands_and_source_geometry() -> Result<()> {
    let mut doc = document();
    let source = Geometry([walls(3.), walls(2.), walls(1.)].concat().into());
    let id = spawn(&mut doc, source.clone(), Mat4::IDENTITY);
    mount(&mut doc)?;
    assert!(current(&doc)?.0.is_empty());
    draw(&mut doc, [2.5, 0.], pattern("外")?)?;
    let outer = current(&doc)?;
    assert_eq!(outer.0.len(), 1);
    let cap = &outer.0[0];
    assert_eq!(cap.region.entity, id);
    assert_eq!(cap.frame.face, FACE);
    assert_eq!(square_area(cap), 20.);
    let ink = cap.albedo.as_ref().unwrap().pixels();
    assert!(ink.pixels().any(|p| p[0] < 120));
    assert!(ink.pixels().any(|p| p[0] == 217));
    assert!(Arc::ptr_eq(&outer.0, &current(&doc)?.0));
    draw(&mut doc, [0., 0.], pattern("岛")?)?;
    let both = current(&doc)?;
    assert_eq!(both.0.len(), 2);
    assert_eq!(both.0.iter().map(square_area).sum::<f32>(), 24.);
    assert!(Arc::ptr_eq(
        &source.0,
        &doc.world.get::<Geometry>(id).unwrap().0
    ));
    assert_eq!(doc.world.query::<&Geometry>().iter(&doc.world).count(), 1);
    replay(&mut doc, false)?;
    assert_eq!(current(&doc)?.0.len(), 1);
    replay(&mut doc, false)?;
    assert!(current(&doc)?.0.is_empty());
    replay(&mut doc, true)?;
    assert_eq!(square_area(&current(&doc)?.0[0]), 20.);
    Ok(())
}

#[test]
fn caps_follow_mirrored_host_and_obey_window_and_filter() -> Result<()> {
    let mut doc = document();
    let host = spawn(
        &mut doc,
        Geometry(walls(1.).into()),
        Mat4::from_scale(Vec3::new(-2., 1., 1.)),
    );
    let owner = mount(&mut doc)?;
    draw(&mut doc, [0., 0.], pattern("单区")?)?;
    let first = current(&doc)?;
    assert_eq!(square_area(&first.0[0]), 8.);
    Transforms.world_batch(
        &mut doc.world,
        &[host],
        Mat4::from_translation(Vec3::new(1., 0.25, 0.)),
        |_, _| Ok(()),
    )?;
    let second = current(&doc)?;
    assert!(!Arc::ptr_eq(&first.0, &second.0));
    assert_eq!(
        first.0[0].albedo.as_ref().unwrap().pixels(),
        second.0[0].albedo.as_ref().unwrap().pixels()
    );
    let cut = Clip {
        enabled: true,
        filter: Arc::default(),
        shape: ClipVolume::new([Some(0.), None, None], [None; 3])?,
    };
    Transforms.create_clip(&mut doc.world, "侧界", Mat4::IDENTITY, cut, |_, _| Ok(()))?;
    assert_eq!(square_area(&current(&doc)?.0[0]), 6.);
    let mut cfg = clips::clip(&doc.world, owner).unwrap().clone();
    Arc::make_mut(&mut cfg.filter).exclude.insert(host);
    Transforms.configure_clip(&mut doc.world, owner, cfg, |_, _| Ok(()))?;
    assert!(current(&doc)?.0.is_empty());
    replay(&mut doc, false)?;
    assert_eq!(square_area(&current(&doc)?.0[0]), 6.);
    Ok(())
}

#[test]
fn caps_repeat_top_down_at_world_scale_and_keep_anchor_phase() -> Result<()> {
    let mut doc = document();
    let host = spawn(&mut doc, Geometry(walls(1.).into()), Mat4::IDENTITY);
    mount(&mut doc)?;
    let mut png = Vec::new();
    let image = image::RgbaImage::from_fn(4, 2, |x, y| {
        image::Rgba([x as u8 * 50, y as u8 * 80, 0, 255])
    });
    image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    draw(&mut doc, [0., 0.], Arc::new(Pattern::image(&png, 0.75)?))?;
    let delta = Vec3::new(0.1825, -0.12, 0.);
    Transforms.world_batch(
        &mut doc.world,
        &[host],
        Mat4::from_translation(delta),
        |_, _| Ok(()),
    )?;
    let caps = current(&doc)?;
    let cap = &caps.0[0];
    assert_eq!(cap.albedo.as_ref().unwrap().pixels().as_ref(), &image);
    let m = &cap.geometry.0[0];
    let mut previous = None;
    for (p, &uv) in m.positions.iter().zip(&m.uv) {
        let world = cap.transform.transform_point3((*p).into()) - delta;
        let phase = glam::Vec2::from(uv) - glam::Vec2::new(world.x / 0.75, world.y / 0.375);
        assert!((phase - phase.round()).length() < 1e-5);
        if let Some(prev) = previous {
            assert_eq!(phase.round(), prev);
        }
        previous = Some(phase.round());
    }
    Ok(())
}

#[test]
fn photo_uses_frozen_materials_and_defers_errors_until_visible() -> Result<()> {
    use crate::archive::Contents;
    use rayweft_material_api::Recipe;
    let mut doc = document();
    let host = spawn(&mut doc, Geometry(walls(1.).into()), Mat4::IDENTITY);
    let owner = mount(&mut doc)?;
    let mut recipe = Recipe::default();
    recipe.settings.rough = 0.25;
    doc.world.insert_resource(Contents {
        enabled: true,
        items: vec![(17, "截面".into(), recipe)],
    });
    doc.paint_section_face(None, FACE, 17, |_, _| Ok(()))?;
    let freeze = |doc: &Document| {
        doc.world
            .resource::<Visibility>()
            .clone()
            .plan_caps(&doc.world)
    };
    let cold = freeze(&doc);
    let preview = current(&doc)?;
    let hot = freeze(&doc);
    doc.world.resource_mut::<Contents>().items[0]
        .2
        .settings
        .rough = 0.8;
    let changed = current(&doc)?;
    assert_eq!(changed.0[0].generated.recipe.settings.rough, 0.8);
    // 首次求值不占用预览锁、不读新的材质、不把旧值写回。缓存命中不再切网格。
    let scope = doc.world.resource::<Visibility>();
    {
        let _held = scope.2.lock().unwrap();
        let (_, caps) = cold.finish(&|| Ok(()))?;
        assert_eq!(caps.0[0].generated.recipe.settings.rough, 0.25);
        assert!(caps != preview);
        let (_, reused) = hot.finish(&|| panic!("命中后不应再次求值"))?;
        assert!(reused == preview);
        let (_, independent) = freeze(&doc).finish(&|| Ok(()))?;
        assert_eq!(independent.0[0].generated.recipe.settings.rough, 0.8);
        assert!(independent != changed);
    }
    assert!(current(&doc)? == changed);
    doc.world.remove_resource::<Contents>();
    let invalid = freeze(&doc);
    let mut cfg = clips::clip(&doc.world, owner).unwrap().clone();
    Arc::make_mut(&mut cfg.filter).exclude.insert(host);
    Transforms.configure_clip(&mut doc.world, owner, cfg, |_, _| Ok(()))?;
    assert!(freeze(&doc).finish(&|| Ok(()))?.1.0.is_empty());
    let err = invalid
        .finish(&|| Ok(()))
        .err()
        .context("活动槽缺失应报错")?;
    assert!(err.to_string().contains("缺少截面材质槽 17"));
    Ok(())
}

#[test]
fn material_face_has_one_history_entry_and_tracks_only_referenced_recipes() -> Result<()> {
    use crate::{archive::Contents, transforms::drawings};
    use rayweft_material_api::{Recipe, generation::Response};
    let mut doc = document();
    spawn(
        &mut doc,
        Geometry([walls(3.), walls(2.), walls(1.)].concat().into()),
        Mat4::IDENTITY,
    );
    let owner = mount(&mut doc)?;
    let mut recipe = Recipe::default();
    recipe.settings.base = [0.1, 0.7, 0.2, 1.];
    recipe.settings.repeat = [2., 3.];
    recipe.settings.degrees = 90.;
    recipe.settings.offset = [0.25, 0.5];
    recipe.maps[1] = Some(Arc::new(image::RgbaImage::new(2, 2)));
    doc.world.insert_resource(Contents {
        enabled: true,
        items: vec![
            (4, "未引用".into(), Recipe::default()),
            (11, "岩板".into(), recipe.clone()),
        ],
    });
    let slot = doc.material_slot(1)?;
    assert_eq!(slot, 11);
    draw(&mut doc, [2.5, 0.], pattern("旧线")?)?;
    let anchor = drawings::bindings(&doc.world, owner)[0].local;
    assert!(
        doc.paint_section_face(None, FACE, 1, |_, _| Ok(()))
            .is_err()
    );
    let mut writes = 0;
    for _ in 0..2 {
        doc.paint_section_face(None, FACE, slot, |_, _| {
            writes += 1;
            Ok(())
        })?;
    }
    assert_eq!(writes, 1);
    assert_eq!(drawings::bindings(&doc.world, owner)[0].local, anchor);
    let full = current(&doc)?;
    assert_eq!(full.0.len(), 2);
    assert_eq!(full.0.iter().map(square_area).sum::<f32>(), 24.);
    for cap in full.0.iter() {
        assert_eq!(cap.geometry.0[0].material, Some(11));
        let generated = &cap.generated;
        assert_eq!(generated.response, Response::Surface);
        assert_eq!(generated.mapping.uv([1., 2.]), [6.25, 2.5]);
        assert_eq!(generated.recipe.settings.repeat, [1.; 2]);
        assert_eq!(generated.recipe.settings.degrees, 0.);
        assert!(Arc::ptr_eq(
            generated.recipe.maps[1].as_ref().unwrap(),
            recipe.maps[1].as_ref().unwrap()
        ));
    }
    doc.world.resource_mut::<Contents>().items[0]
        .2
        .settings
        .rough = 0.4;
    assert!(current(&doc)? == full);
    doc.world.resource_mut::<Contents>().items[1]
        .2
        .settings
        .rough = 0.1;
    let edited = current(&doc)?;
    assert!(edited != full);
    assert!(Arc::ptr_eq(&full.0[0].geometry.0, &edited.0[0].geometry.0));
    assert!(
        edited
            .0
            .iter()
            .all(|c| c.generated.recipe.settings.rough == 0.1)
    );
    replay(&mut doc, false)?;
    let before = current(&doc)?;
    assert_eq!(before.0.len(), 1);
    assert_eq!(before.0[0].generated.response, Response::Graphic);
    replay(&mut doc, true)?;
    assert_eq!(current(&doc)?.0.len(), 2);
    Ok(())
}

#[test]
fn material_cutout_survives_integer_periods_and_keeps_local_phase() -> Result<()> {
    use crate::{archive::Contents, picking::Picking};
    use rayweft_material_api::Recipe;

    let mut doc = document();
    spawn(&mut doc, Geometry(walls(1.).into()), Mat4::IDENTITY);
    mount(&mut doc)?;
    // 一个周期跨 64 米，负 U 落在透明的右半张，正 U 落在实心的左半张。
    // 两个探针离接缝各有三个纹素；不依赖截止值附近的舍入。
    let mut recipe = Recipe::default();
    recipe.settings.repeat = [1. / 64., 1.];
    recipe.settings.cutoff = 0.5;
    recipe.maps[0] = Some(Arc::new(image::RgbaImage::from_fn(256, 8, |x, _| {
        image::Rgba([255, 0, 0, if x < 128 { 255 } else { 0 }])
    })));
    doc.world.insert_resource(Contents {
        enabled: true,
        items: vec![(11, "半幅".into(), recipe)],
    });
    doc.paint_section_face(None, FACE, 11, |_, _| Ok(()))?;
    let mut probe = |offset| -> Result<_> {
        doc.world.resource_mut::<Contents>().items[0]
            .2
            .settings
            .offset = [offset, 0.];
        let caps = current(&doc)?;
        let visible = [-0.75, 0.75].map(|x| {
            Picking
                .ray(&mut doc.world, Vec3::new(x, 0., -2.), Vec3::Z)
                .is_some_and(|hit| hit.position.z.abs() < 1e-5)
        });
        Ok((caps, visible))
    };
    let (far, hits) = probe(-786432.)?;
    assert_eq!(hits, [false, true], "整周期不应抹掉镂空相位");
    let (near, hits) = probe(0.)?;
    assert_eq!(hits, [false, true]);
    assert!(Arc::ptr_eq(&far.0[0].geometry.0, &near.0[0].geometry.0));
    assert_eq!(probe(0.5)?.1, [true, false]);
    Ok(())
}

#[test]
fn repeated_mapping_preserves_gradients_far_from_the_frame_origin() {
    use rayweft_material_api::generation::Mapping;

    // 旋转后的两轴各自跨过多个周期。整周期平移后，分数相位和跨距都要保留。
    let map = Mapping {
        origin_m: [0., 0.],
        du: [0., -4.],
        dv: [-8., 0.],
        translation: [0.125, 0.75],
    };
    let start = [8_388_608., -4_194_304.];
    let local = map.repeated_near(start);
    assert_eq!(local.uv(start), [0.125, 0.75]);
    let end = [start[0] + 0.5, start[1] + 1.];
    assert_eq!(local.uv(end), [-3.875, -3.25]);
}

#[test]
fn section_phase_reopens_only_after_confirmed_replacement() -> Result<()> {
    use crate::{
        archive::{Contents, Usd},
        import::ModelFormat,
        picking::Picking,
    };
    use rayweft_material_api::Recipe;
    use rayweft_output::{Decision, Selection, Target};
    use std::path::Path;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("方管封口.usdz");
    let mut doc = Usd.open(Path::new("examples/section-demo.usda"))?;
    let slot = doc.material_slot(0)?;
    let face = Face {
        volume: 0,
        axis: 2,
        upper: true,
    };
    doc.paint_section_face(None, face, slot, |_, _| Ok(()))?;
    let mut recipe = Recipe::default();
    recipe.settings.cutoff = 0.5;
    recipe.settings.repeat = [1., 1. / 64.];
    recipe.settings.degrees = 90.;
    recipe.settings.offset = [-786432., 0.];
    recipe.maps[0] = Some(Arc::new(image::RgbaImage::from_fn(256, 8, |x, _| {
        image::Rgba([255, 0, 0, if x < 128 { 255 } else { 0 }])
    })));
    doc.world.insert_resource(Contents {
        enabled: true,
        items: vec![(slot, "半幅".into(), recipe)],
    });
    let original = doc.export_snapshot(None)?;
    original.save(&path)?;
    doc.world.resource_mut::<Contents>().items[0]
        .2
        .settings
        .offset[0] += 0.5;
    let changed = doc.export_snapshot(None)?;
    let select = |answer| {
        Target::select(vec![path.clone()], |conflicts| {
            assert_eq!(conflicts, [path.as_path()]);
            Ok(answer)
        })
    };
    let reopen = || -> Result<_> {
        let mut restored = Usd.open(&path)?;
        let slot = restored.material_slot(0)?;
        let u = crate::materials::effective(&restored.world, slot)?
            .settings
            .offset[0];
        let hits = [0.75, -0.75].map(|y| {
            Picking
                .ray(&mut restored.world, Vec3::new(-3.5, y, 2.), -Vec3::Z)
                .is_some_and(|hit| hit.position.z.abs() < 1e-5)
        });
        Ok((u, hits))
    };
    assert!(matches!(select(Decision::Cancel)?, Selection::Cancel));
    assert_eq!(reopen()?, (-786432., [true, false]));
    let Selection::Ready(confirmed) = select(Decision::Replace)? else {
        anyhow::bail!("确认后没有取得写入目标");
    };
    changed.publish(&confirmed[0])?;
    // 同一个旧确认不能被延迟回执复用来写回旧相位。
    assert!(original.publish(&confirmed[0]).is_err());
    assert_eq!(reopen()?, (-786431.5, [false, true]));
    Ok(())
}
