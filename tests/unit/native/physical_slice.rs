//! 必须由真实网格产生照明差异，不能给灯板改强度冒充切掉一半。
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

#[test]
fn physical_slice_library_whole_instance_preserves_native_pbr() -> Result<()> {
    // 真正走 glTF 库引用，故意只提供位置：分类不应需要渲染器生成的法线和 UV。
    let positions: [[f32; 3]; 3] = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]];
    let desc = serde_json::json!({
        "asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
        "materials":[{"name":"外部材质"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],
        "nodes":[{"mesh":0},{"mesh":0,"translation":[2,0,0]}],"scenes":[{"nodes":[0,1]}]
    });
    let bytes = crate::fbx::pack(desc, bytemuck::cast_slice(&positions).to_vec())?;
    let mut doc = crate::scene::Document::parse(&bytes)?;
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
    let error = run(0.5).err().context("不可把局部裁剪当成未改变")?;
    assert!(format!("{error:#}").contains("局部改写"));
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
