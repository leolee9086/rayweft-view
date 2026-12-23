//! 必须由真实网格产生照明差异，不能给灯板改强度冒充切掉一半。
#[path = "library_slice.rs"]
mod library;

use super::{lamp_regions, lamp_scene};
use crate::{
    archive::Usd,
    clipping::{ClipVolume, Filter, Placed, Visibility},
    import::ModelFormat,
    native::Snapshot,
    trace::Illumination,
};
use anyhow::{Context, Result};
use bevy_ecs::entity::Entity;
use glam::{Mat4, Vec3};
use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

fn above(id: Entity, y: f32) -> Result<Visibility> {
    let shape = ClipVolume::new([None, Some(y), None], [None; 3])?;
    Ok(Visibility::new(vec![Placed::new(
        shape,
        Mat4::IDENTITY,
        Filter {
            include: Some([id].into()),
            ..Default::default()
        },
    )?]))
}

fn entity(src: &Snapshot, index: usize) -> Entity {
    src.bindings
        .objects
        .iter()
        .find_map(|(&id, &i)| (i == index).then_some(id))
        .unwrap()
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_empty_preserves_sky_and_clears_emitters() -> Result<()> {
    let (doc, src, camera, mut trace) = lamp_scene()?;
    let shape = ClipVolume::new([None, Some(20.), None], [None; 3])?;
    let scope = Visibility::new(vec![Placed::new(shape, Mat4::IDENTITY, Filter::default())?]);
    let (empty, stats) = src.physical_slice(&doc.world, &scope, &AtomicBool::new(false))?;
    assert_eq!(stats.removed_instances, 2);
    assert!(empty.instances.is_empty() && empty.bindings.objects.is_empty());
    for sky in [0.25, 0.] {
        trace.reopen_lit(
            Path::new("./corner.skp"),
            camera,
            [160, 160],
            Some(&empty),
            Illumination::UniformSky(sky),
        )?;
        for _ in 0..4 {
            trace.core.render(1, |_, _| {});
        }
        let rgb = trace.core.read_hdr()?;
        let means = lamp_regions(&rgb);
        eprintln!("empty sky={sky}, means={means:?}");
        assert_eq!(rgb.len(), 160 * 160 * 3);
        assert!(rgb.iter().all(|v| v.is_finite() && (v - sky).abs() < 0.002));
    }
    Ok(())
}

fn external_panels() -> Result<crate::scene::Document> {
    // 真正走 glTF 库引用，故意只提供位置：分类不应需要渲染器生成的法线和 UV。
    let positions: [[f32; 3]; 3] = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]];
    let desc = serde_json::json!({
        "asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
        "materials":[{"name":"外部材质"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],
        "nodes":[{"mesh":0},{"mesh":0,"translation":[2,0,0]}],"scenes":[{"nodes":[0,1]}]
    });
    let bytes = crate::fbx::pack(desc, bytemuck::cast_slice(&positions).to_vec())?;
    crate::scene::Document::parse(&bytes)
}

#[test]
fn physical_slice_active_geometry_is_independent_of_undo_slots() -> Result<()> {
    use crate::transforms::Transforms;
    let mut doc = Usd.open(Path::new("tests/fixtures/clip-twins.usda"))?;
    let old = doc.active_snapshot().unwrap();
    let id = entity(&old, 0);
    let dx = Mat4::from_translation(Vec3::new(2., 1., -0.5));
    Transforms.world_batch(&mut doc.world, &[id], dx, |_, _| Ok(()))?;
    let moved = doc.active_snapshot().unwrap();
    let matrix = dx * old.instances[0].1;
    assert_eq!(moved.instances[moved.bindings.objects[&id]].1, matrix);
    Transforms.delete_branch(&mut doc.world, id, |_, _| Ok(()))?;
    assert_eq!(doc.native_snapshot().unwrap().instances.len(), 2);
    let deleted = doc.active_snapshot().unwrap();
    assert_eq!(deleted.instances.len(), 1);
    assert_eq!(entity(&deleted, 0), entity(&old, 1));
    Transforms.replay_with(&mut doc.world, false, |_, _| Ok(()))?;
    let restored = doc.active_snapshot().unwrap();
    assert_eq!(restored.instances[restored.bindings.objects[&id]].1, matrix);
    assert!(Arc::ptr_eq(
        &old.instances[0].0.0,
        &restored.instances[restored.bindings.objects[&id]].0.0
    ));
    assert!(!deleted.bindings.objects.contains_key(&id));
    let scene = crate::trace::FrozenScene::new(
        &doc,
        Path::new("./twins.usda"),
        Some(deleted),
        Illumination::Studio,
    )?;
    let foreign = bevy_ecs::world::World::new();
    assert!(
        scene
            .evaluate(foreign.id(), true, None, &AtomicBool::new(false))
            .is_err()
    );
    assert!(
        scene
            .evaluate(doc.world.id(), true, None, &AtomicBool::new(true))
            .is_err()
    );
    Ok(())
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_slice_frozen_book_and_emitter_do_not_follow_later_edits() -> Result<()> {
    use rayweft_material_api::Edit;
    let (mut doc, source, camera, mut editor) = lamp_scene()?;
    let bridge = crate::materials::Bridge::default();
    bridge.start(1, &mut doc.world, &mut editor)?;
    let path = Path::new("./corner.skp");
    let panel = entity(
        &source,
        source
            .instances
            .iter()
            .position(|i| &*i.2 == "panel")
            .unwrap(),
    );
    let stop = AtomicBool::new(false);
    let red = |power| Edit::Emission(0, [1., 0., 0.], power);
    bridge.execute(1, &mut doc.world, &mut editor, red(8.))?;
    editor.core.set_background_ev(1.25);
    let batch = editor.freeze_scene(&mut doc, path)?;
    bridge.execute(1, &mut doc.world, &mut editor, red(2.))?;
    editor.core.set_background_ev(-1.);
    let measure = |scene: &mut crate::trace::Trace| -> Result<_> {
        for _ in 0..48 {
            scene.core.render(1, |_, _| {});
        }
        Ok(lamp_regions(&scene.core.read_hdr()?))
    };
    let before = measure(&mut editor)?;
    let frame = editor.core.frame;
    let render = |scope: Option<Visibility>| -> Result<_> {
        let shot = batch.evaluate(doc.world.id(), true, scope.as_ref(), &stop)?;
        let (mut scene, stats) = shot.open(editor.core.g.for_scene(), camera, [160, 160], &stop)?;
        assert_eq!(scene.core.g.device, editor.core.g.device);
        assert_eq!(scene.core.background_ev(), 1.25);
        Ok((measure(&mut scene)?, stats.unwrap()))
    };
    let (half, cut) = render(Some(above(panel, 0.)?))?;
    let (off, removed) = render(Some(above(panel, 2.)?))?;
    let (full, whole) = render(None)?;
    assert_eq!(cut.cut_triangles, 2);
    assert_eq!(removed.removed_instances, 1);
    assert_eq!(whole, Default::default());
    assert_eq!(editor.core.frame, frame);
    assert_eq!(editor.core.background_ev(), -1.);
    let after = measure(&mut editor)?;
    bridge.execute(1, &mut doc.world, &mut editor, Edit::Undo)?;
    let undone = measure(&mut editor)?;
    println!(
        "冻结发光 8：裁半 {half:?}、移除 {off:?}、完整 {full:?}。编辑强度 2 前后 {before:?}/{after:?}，撤销 {undone:?}"
    );
    for i in 0..2 {
        assert!(full[i] > 0.1);
        assert!((half[i] / full[i] - 0.5).abs() < 0.05 && off[i].abs() < 1e-4);
        for actual in [before, after] {
            assert!((actual[i] / full[i] - 0.25).abs() < 0.04);
        }
        assert!((undone[i] / full[i] - 1.).abs() < 0.08);
    }
    // 判定开放切口时也应使用同一批次的有效配方，而非编辑后的薄片设置。
    let mut glass = bridge.export(&doc.world, Some(0))?.items.remove(0).2;
    glass.settings.transmission = 0.9;
    glass.settings.thin = false;
    bridge.execute(
        1,
        &mut doc.world,
        &mut editor,
        Edit::Replace(0, Box::new(glass.clone())),
    )?;
    let solid = editor.freeze_scene(&mut doc, path)?;
    glass.settings.thin = true;
    bridge.execute(
        1,
        &mut doc.world,
        &mut editor,
        Edit::Replace(0, Box::new(glass)),
    )?;
    for (src, expected) in [(solid, 1), (editor.freeze_scene(&mut doc, path)?, 0)] {
        let evaluated = src.evaluate(doc.world.id(), true, Some(&above(panel, 0.)?), &stop)?;
        let (_, stats) = evaluated.open(editor.core.g.for_scene(), camera, [80, 80], &stop)?;
        assert_eq!(stats.unwrap().open_transmission_instances, expected);
    }
    Ok(())
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_slice_removed_library_does_not_shift_surviving_materials() -> Result<()> {
    use crate::{
        camera::Orbit,
        trace::{FrozenScene, Trace},
    };
    let mut doc = external_panels()?;
    let native = Usd.open(Path::new("tests/fixtures/clip-twins.usda"))?;
    doc.append(native)?;
    let src = doc.active_snapshot().unwrap();
    let remove_library = |src: &Snapshot| -> Result<Visibility> {
        let ids = src
            .bindings
            .objects
            .iter()
            .filter_map(|(&id, &i)| src.instances[i].3.is_some().then_some(id))
            .collect();
        Ok(Visibility::new(vec![Placed::new(
            ClipVolume::new([None, Some(5.), None], [None; 3])?,
            Mat4::IDENTITY,
            Filter {
                include: Some(ids),
                ..Default::default()
            },
        )?]))
    };
    let clip = remove_library(&src)?;
    let path = Path::new("./mixed.glb");
    let camera =
        Orbit::fit(Vec3::splat(-2.), Vec3::splat(2.), 1.).look_at(Vec3::Z * 6., Vec3::ZERO)?;
    let size = [128, 128];
    let mut editor = Trace::open_lit(
        crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
        path,
        camera,
        size,
        Some(&src),
        Illumination::UniformSky(0.),
    )?;
    let bridge = crate::materials::Bridge::default();
    bridge.start(1, &mut doc.world, &mut editor)?;
    for (row, color) in [(0, [1., 0., 0.]), (1, [0., 1., 0.])] {
        bridge.execute(
            1,
            &mut doc.world,
            &mut editor,
            rayweft_material_api::Edit::Emission(row, color, 4.),
        )?;
    }
    let contents = bridge.export(&doc.world, None)?;
    assert_eq!(
        contents.items.iter().map(|e| e.0).collect::<Vec<_>>(),
        [0, 2]
    );
    let scene = editor.freeze_scene(&mut doc, path)?;
    // 再用相同配方模拟从档案恢复、尚未建立材质书的无窗口入口。
    let mut saved = external_panels()?;
    saved.append(Usd.open(Path::new("tests/fixtures/clip-twins.usda"))?)?;
    saved.world.insert_resource(contents);
    let saved_src = saved.active_snapshot().unwrap();
    let saved_clip = remove_library(&saved_src)?;
    let imported = FrozenScene::new(&saved, path, Some(saved_src), Illumination::UniformSky(0.))?;
    let stop = AtomicBool::new(false);
    for (scene, world, clip) in [
        (scene, doc.world.id(), clip),
        (imported, saved.world.id(), saved_clip),
    ] {
        let (mut photo, stats) = scene.evaluate(world, true, Some(&clip), &stop)?.open(
            editor.core.g.for_scene(),
            camera,
            size,
            &stop,
        )?;
        assert_eq!(stats.unwrap().removed_instances, 2);
        for _ in 0..4 {
            photo.core.render(1, |_, _| {});
        }
        let data = photo.core.read_hdr()?;
        let (rgb, rest) = data.as_chunks::<3>();
        assert!(rest.is_empty());
        let peak = [0, 1].map(|c| rgb.iter().map(|p| p[c]).fold(0., f32::max));
        println!("移除外部库后原生材质峰值：{peak:?}");
        assert!(peak[0] < 1e-4 && peak[1] > 3.5);
    }
    Ok(())
}

#[test]
fn physical_slice_library_whole_and_partial_without_vertex_attributes() -> Result<()> {
    let mut doc = external_panels()?;
    let src = doc.native_snapshot().context("刚体网格库应当保留实例")?;
    let id = entity(&src, 0);
    let run = |y| src.physical_slice(&doc.world, &above(id, y)?, &AtomicBool::new(false));
    let (all, stats) = run(-1.)?;
    assert_eq!(stats, Default::default());
    assert!(Arc::ptr_eq(&src.instances, &all.instances));
    let (one, stats) = run(2.)?;
    assert_eq!((stats.removed_instances, stats.removed_triangles), (1, 1));
    assert_eq!(one.instances.len(), 1);
    assert!(one.instances[0].3.is_some());
    assert_eq!(entity(&one, 0), entity(&src, 1));
    let mut target = threert_render::world::World::default();
    crate::trace::populate(&mut target, &one)?;
    let (cut, stats) = run(0.5)?;
    assert_eq!(
        (
            stats.changed_instances,
            stats.cut_triangles,
            stats.fragments
        ),
        (1, 1, 1)
    );
    assert_ne!(cut.libraries.0[0].uri()?, src.libraries.0[0].uri()?);
    assert_eq!(cut.instances[0].3.unwrap().mesh, 1);
    assert_eq!(cut.instances[1].3.unwrap().mesh, 0);
    assert_eq!(src.instances[0].3.unwrap().mesh, 0);
    assert_eq!(cut.instances[0].1, src.instances[0].1);
    let model = cut.libraries.0[0].model()?.model();
    let local = |id: &str| model.triangles(Mat4::IDENTITY, Some(&[id.to_owned()]), None);
    assert_eq!(
        local("0")?,
        src.libraries.0[0]
            .model()?
            .model()
            .triangles(Mat4::IDENTITY, Some(&["0".into()]), None)?
    );
    let result = local("1")?;
    assert_eq!(result.len(), 1);
    let t = &result[0];
    assert_eq!(t.n, [Vec3::Z; 3]);
    assert_eq!(t.uv, [glam::Vec2::ZERO; 3]);
    assert_eq!(t.material, Some(0));
    assert!(t.p.iter().all(|p| p.y >= 0.5));
    assert_eq!((t.p[1] - t.p[0]).cross(t.p[2] - t.p[0]), Vec3::Z * 0.25);
    assert!(
        src.physical_slice(&doc.world, &above(id, 0.5)?, &AtomicBool::new(true))
            .is_err()
    );
    Ok(())
}

#[test]
fn physical_slice_disconnected_glass_and_original_seam() -> Result<()> {
    let mut doc = Usd.open(Path::new("tests/fixtures/clip-twins.usda"))?;
    let mut src = doc.native_snapshot().unwrap();
    let id = entity(&src, 0);
    let mut part = src.instances[0].0.0[0].clone();
    let mat = part.material.unwrap();
    src.surfaces.insert(
        mat,
        rayweft_material_api::Settings {
            transmission: 0.9,
            thin: false,
            ..Default::default()
        },
    );
    // 同材质、同实例、同一索引流中两个独立闭合四面体，各自整留或整去。
    part.positions = [-2., 1.]
        .into_iter()
        .flat_map(|y| [[0., y, 0.], [1., y, 0.], [0., y, 1.], [0., y + 1., 0.]])
        .collect();
    part.indices = [0, 4]
        .into_iter()
        .flat_map(|base| [0, 1, 2, 0, 3, 1, 1, 3, 2, 2, 3, 0].map(|j| j + base))
        .collect();
    part.normals = vec![[0., 0., 1.]; 8];
    part.uv = vec![[0.; 2]; 8];
    let run = |mut src: Snapshot, part| -> Result<_> {
        let slot = &mut Arc::make_mut(&mut src.instances)[0];
        slot.0.0 = vec![part].into();
        slot.1 = Mat4::IDENTITY;
        src.physical_slice(&doc.world, &above(id, 0.)?, &AtomicBool::new(false))
    };
    let (one, stats) = run(src.clone(), part.clone())?;
    assert_eq!(one.instances[0].0.0[0].indices.len(), 12);
    assert_eq!(
        (stats.removed_triangles, stats.open_transmission_instances),
        (4, 0)
    );
    // 法线接缝处顶点号不同，切线恰好就是原边，实际打开切口但没有跨面三角形。
    part.positions = vec![
        [0., 0., 0.],
        [1., 0., 0.],
        [0., 1., 0.],
        [1., -0., 0.],
        [0., 0., 0.],
        [0., -1., 0.],
    ];
    part.indices = (0..6).collect();
    part.normals.truncate(6);
    part.uv.truncate(6);
    let (_, stats) = run(src, part)?;
    assert_eq!(
        (stats.cut_triangles, stats.open_transmission_instances),
        (0, 1)
    );
    Ok(())
}

#[test]
fn physical_slice_instance_material_and_boundary() -> Result<()> {
    let mut doc = Usd.open(Path::new("tests/fixtures/clip-twins.usda"))?;
    let mut src = doc.native_snapshot().context("双板应有原生几何")?;
    let stop = AtomicBool::new(false);
    let id = entity(&src, 0);
    let first = &src.instances[0].0.0;
    let second = &src.instances[1].0.0;
    assert!(Arc::ptr_eq(first, second));
    let scope = above(id, 0.)?;
    let (next, stats) = src.physical_slice(&doc.world, &scope, &stop)?;
    assert_eq!((stats.changed_instances, stats.removed_instances), (1, 0));
    assert!(!Arc::ptr_eq(&next.instances[0].0.0, first));
    assert!(Arc::ptr_eq(&next.instances[1].0.0, second));
    assert_eq!(next.instances[0].0.0[0].material, first[0].material);
    let (same, _) = src.physical_slice(&doc.world, &above(id, -20.)?, &stop)?;
    assert!(Arc::ptr_eq(&src.instances, &same.instances));
    let mat = first[0].material.unwrap();
    let name = src.materials[&mat].name.clone();
    let mut medium = rayweft_material_api::Settings {
        transmission: 0.9,
        thin: false,
        ..Default::default()
    };
    src.set_surface(mat, &name, medium.clone())?;
    let (open, stats) = src.physical_slice(&doc.world, &scope, &stop)?;
    assert_eq!(stats.open_transmission_instances, 1);
    assert_eq!(open.surfaces[&mat], medium);
    // 整体移除没有暴露半个壳，另一个实例重新占第一个槽。
    let (removed, stats) = src.physical_slice(&doc.world, &above(id, 20.)?, &stop)?;
    assert_eq!(stats.removed_instances, 1);
    assert_eq!(entity(&removed, 0), entity(&src, 1));
    medium.thin = true;
    src.surfaces.insert(mat, medium);
    let (_, thin) = src.physical_slice(&doc.world, &scope, &stop)?;
    assert_eq!(
        (thin.changed_instances, thin.open_transmission_instances),
        (1, 0)
    );
    assert!(
        src.physical_slice(&doc.world, &scope, &AtomicBool::new(true))
            .is_err()
    );
    Ok(())
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_slice_emitter_matches_hand_cut_and_recovers() -> Result<()> {
    let (doc, src, camera, mut trace) = lamp_scene()?;
    let index = src
        .instances
        .iter()
        .position(|row| &*row.2 == "panel")
        .context("缺少斜灯板")?;
    let id = entity(&src, index);
    let cut = |y| src.physical_slice(&doc.world, &above(id, y)?, &AtomicBool::new(false));
    let (half, stats) = cut(0.)?;
    let (gone, removed) = cut(2.)?;
    assert_eq!((stats.cut_triangles, stats.fragments), (2, 3));
    assert_eq!(
        (removed.removed_triangles, removed.removed_instances),
        (2, 1)
    );
    let p = &half.instances[index].0.0[0];
    let mut area = 0.;
    for tri in p.indices.as_chunks::<3>().0 {
        let [a, b, c] = tri.map(|j| Vec3::from(p.positions[j as usize]));
        let cross = (b - a).cross(c - a);
        assert!(cross.x > 0. && cross.z > 0.);
        area += 0.5 * cross.length();
    }
    assert!((area - 1.36_f32.sqrt()).abs() < 1e-6);
    for ((pos, uv), n) in p.positions.iter().zip(&p.uv).zip(&p.normals) {
        assert!(pos[1] >= 0. && ((pos[1] + 1.) * 0.5 - uv[1]).abs() < 1e-6);
        assert!((Vec3::from(*n).length() - 1.).abs() < 1e-6);
    }
    // 独立参考：直接把矩形两个下角抬到中线，仍只有原对角线分出的两片。
    let mut manual = src.clone();
    let panel = &mut Arc::make_mut(&mut manual.instances)[index].0;
    let geom = &mut Arc::make_mut(&mut panel.0)[0];
    for j in [0, 1] {
        geom.positions[j][1] = 0.;
        geom.uv[j][1] = 0.5;
    }
    let mut measure = |input: Option<&Snapshot>| -> Result<[f32; 2]> {
        if let Some(snapshot) = input {
            trace.reopen_lit(
                Path::new("./corner.skp"),
                camera,
                [160, 160],
                Some(snapshot),
                Illumination::UniformSky(0.),
            )?;
        }
        for _ in 0..64 {
            trace.core.render(1, |_, _| {});
        }
        Ok(lamp_regions(&trace.core.read_hdr()?))
    };
    let full = measure(None)?;
    let sliced = measure(Some(&half))?;
    let reference = measure(Some(&manual))?;
    let dark = measure(Some(&gone))?;
    let restored = measure(Some(&src))?;
    println!(
        "保留面积 {area} m²；线性红 [灯,墙] 原始 {full:?}，裁半 {sliced:?}，手工 {reference:?}，裁尽 {dark:?}，恢复 {restored:?}"
    );
    assert!(full[0] > 1. && full[1] > 1e-4);
    for i in 0..2 {
        assert!((0.25..0.75).contains(&(reference[i] / full[i])));
        assert!((sliced[i] / reference[i] - 1.).abs() < 0.08);
        assert!(dark[i].abs() < 0.01 * full[i]);
        assert!((restored[i] / full[i] - 1.).abs() < 0.08);
    }
    Ok(())
}
