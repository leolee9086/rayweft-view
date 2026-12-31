use super::*;

#[test]
#[ignore = "需要可创建设备的显卡"]
fn trace_rejects_non_unified_device_before_loading_assets() -> Result<()> {
    let gpu = crate::device::open(crate::device::Workload::Raster, None, |_| {})?;
    let camera = Orbit::fit(Vec3::splat(-1.), Vec3::ONE, 1.);
    let err = Trace::open(gpu, Path::new("unexpected.glb"), camera, [96, 54])
        .err()
        .context("光栅预览设备不应被用于光追")?;
    assert!(err.to_string().contains("必须使用统一管线设备"), "{err:#}");
    Ok(())
}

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

#[test]
fn hidden_changes_cover_geometry_lights_and_presence() -> Result<()> {
    use crate::clipping::Visibility;
    use crate::native::InstanceBindings;
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;
    let mut ecs = bevy_ecs::world::World::new();
    let plate = ecs.spawn_empty().id();
    let parked = ecs.spawn_empty().id();
    let lamp = ecs.spawn_empty().id();
    let camera = ecs.spawn_empty().id();
    let mut world = World::default();
    for (id, name) in [(4u32, "plate"), (5, "parked"), (6, "lamp")] {
        world.set_object(id, name.into(), None, Kind::Group, true, false)?;
    }
    let bindings = InstanceBindings {
        world: ecs.id(),
        objects: Arc::new(HashMap::from([(plate, 0usize), (parked, 1usize)])),
    };
    let lights = HashMap::from([(lamp, 6u32)]);
    // 无框但隐藏几何与灯具：is_empty 只表达没有框，隐藏仍然必须生效。
    let hidden = Visibility::mounted(
        Vec::new(),
        Arc::new(HashSet::from([plate, lamp, camera])),
        true,
    );
    assert!(hidden.is_empty());
    assert!(hidden.hides_geometry());
    let presence = HashSet::from([parked]);
    let changes = hidden_changes(
        Some(&bindings),
        &lights,
        &world.objects,
        None,
        Some(&hidden),
        &presence,
    );
    assert_eq!(changes, vec![(4, false), (6, false)]);
    for (id, shown) in changes {
        world.set_visible(id, shown)?;
    }
    assert!(!world.shown(4) && !world.shown(6));
    // 停放与显示隐藏取交集：恢复显示集合不能显示仍被停放的实体。
    let clear = Visibility::mounted(Vec::new(), Arc::default(), false);
    let parked_presence = HashSet::from([plate]);
    let changes = hidden_changes(
        Some(&bindings),
        &lights,
        &world.objects,
        Some(&hidden),
        Some(&clear),
        &parked_presence,
    );
    assert_eq!(changes, vec![(6, true)]);
    for (id, shown) in changes {
        world.set_visible(id, shown)?;
    }
    assert!(!world.shown(4) && world.shown(6));
    // 停放的灯具即使未隐藏也不可见；取消停放后才恢复。
    let parked_lamp = HashSet::from([lamp]);
    let changes = hidden_changes(
        Some(&bindings),
        &lights,
        &world.objects,
        Some(&clear),
        Some(&clear),
        &parked_lamp,
    );
    assert!(changes.is_empty(), "已在渲染世界不可见时不再提交");
    Ok(())
}

#[test]
fn hiding_a_light_only_toggles_render_visibility() -> Result<()> {
    use crate::clipping::Visibility;
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;
    let light = threert_render::desc::Light::Point {
        color: [1., 0.5, 0.25],
        intensity: 42.,
        cast_shadow: true,
        radius: 0.,
        range: 0.,
        volumetric_scattering: 1.,
        specular_scale: 1.,
    };
    let mut world = World::default();
    world.set_object(5, "lamp".into(), None, Kind::Light(light), true, false)?;
    let mut ecs = bevy_ecs::world::World::new();
    let entity = ecs.spawn_empty().id();
    let hidden = Visibility::mounted(Vec::new(), Arc::new(HashSet::from([entity])), false);
    let lights = HashMap::from([(entity, 5u32)]);
    let changes = hidden_changes(
        None,
        &lights,
        &world.objects,
        None,
        Some(&hidden),
        &HashSet::new(),
    );
    assert_eq!(changes, vec![(5, false)]);
    for (id, shown) in changes {
        world.set_visible(id, shown)?;
    }
    assert!(!world.shown(5), "灯具对象必须对全部光线不可见");
    match &world.objects[&5].kind {
        Kind::Light(threert_render::desc::Light::Point {
            color, intensity, ..
        }) => {
            assert_eq!(*intensity, 42.);
            assert_eq!(*color, [1., 0.5, 0.25]);
        }
        _ => panic!("灯具类型被改写"),
    }
    assert!(world.objects[&5].cast_shadow, "原始阴影开关不由显隐改写");
    Ok(())
}

#[test]
fn physical_slice_drops_hidden_instances_without_clipping() -> Result<()> {
    use crate::clipping::Visibility;
    use crate::scene::{Geometry, Node};
    use bevy_ecs::prelude::With;
    use glam::Mat4;
    use std::collections::HashSet;
    use std::sync::{Arc, atomic::AtomicBool};
    let header = serde_json::to_vec(&json!({
        "nodes":[
            {"name":"room","matrix":Mat4::IDENTITY.to_cols_array(),"children":[1,2]},
            {"name":"panel","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0},
            {"name":"wall","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":1}
        ],
        "materials":[{"name":"a","double":true,"color":[0.5,0.5,0.5,1]},{"name":"b","double":true,"color":[0.5,0.5,0.5,1]}],
        "images":0,"meshes":2
    }))?;
    let mut buf = b"RWAS0001".to_vec();
    buf.extend((header.len() as u64).to_le_bytes());
    buf.extend(header);
    for id in 0..2u32 {
        buf.extend(bytemuck::cast_slice::<u32, u8>(&[1, id, 4, 6]));
        buf.extend(bytemuck::cast_slice::<f32, u8>(&[
            0., 0., 0., 1., 0., 0., 1., 1., 0., 0., 1., 0.,
        ]));
        buf.extend(bytemuck::cast_slice::<[f32; 3], u8>(&[[0., 0., 1.]; 4]));
        buf.extend(bytemuck::cast_slice::<f32, u8>(&[
            0., 0., 1., 0., 1., 1., 0., 1.,
        ]));
        buf.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2, 0, 2, 3]));
    }
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    let mut doc = crate::native::decode(&buf, &textures)?;
    let ids: Vec<_> = doc
        .world
        .query_filtered::<(bevy_ecs::entity::Entity, &Node), With<Geometry>>()
        .iter(&doc.world)
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids.len(), 2);
    let snapshot = doc.native_snapshot().context("缺少原生快照")?;
    let stop = AtomicBool::new(false);
    // 无框，仅隐藏一个几何：整体剔除，不产生裁剪面或截面。
    let hidden = Visibility::mounted(Vec::new(), Arc::new(HashSet::from([ids[0]])), true);
    let (sliced, stats) = snapshot.physical_slice(&doc.world, &hidden, &stop)?;
    assert_eq!(stats.hidden_instances, 1);
    assert_eq!(stats.removed_instances, 0);
    assert_eq!(stats.changed_instances, 0);
    assert_eq!(stats.removed_triangles, 0);
    assert_eq!(sliced.instances.len(), 1);
    assert!(!sliced.bindings.objects.contains_key(&ids[0]));
    assert_eq!(sliced.bindings.objects.get(&ids[1]), Some(&0));
    // 不隐藏、不裁剪：原样返回，几何和绑定都不变。
    let clear = Visibility::new(Vec::new());
    let (same, stats) = snapshot.physical_slice(&doc.world, &clear, &stop)?;
    assert_eq!(stats, Default::default());
    assert_eq!(same.instances.len(), 2);
    assert_eq!(same.bindings.objects.len(), 2);
    Ok(())
}

#[test]
#[ignore = "需要硬件光追"]
fn hidden_emitter_geometry_leaves_all_light_paths() -> Result<()> {
    use crate::camera::Orbit;
    use crate::clipping::Visibility;
    use crate::scene::Geometry;
    use crate::trace::Illumination;
    use bevy_ecs::prelude::With;
    use glam::{Mat4, Vec3};
    use std::collections::HashSet;
    use std::sync::Arc;
    // 左侧斜灯板（红色自发光）照亮右侧接收墙；右侧区域没有相机直见的发射三角形。
    let header = serde_json::to_vec(&json!({
        "nodes":[{"name":"room","matrix":Mat4::IDENTITY.to_cols_array(),"children":[1,2]},{"name":"panel","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0},{"name":"receiver","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":1}],
        "materials":[{"name":"lamp","double":true,"color":[0.25,0.25,0.25,1]},{"name":"wall","double":true,"color":[0.45,0.45,0.45,1]}],
        "images":0,"meshes":2
    }))?;
    let mut buf = b"RWAS0001".to_vec();
    buf.extend((header.len() as u64).to_le_bytes());
    buf.extend(header);
    for (id, x, z, end, n) in [
        (0, -1., 1., -0.4, [0.857, 0., 0.514]),
        (1, -0.4, 0., 1., [0., 0., 1.]),
    ] {
        buf.extend(bytemuck::cast_slice::<u32, u8>(&[1, id, 4, 6]));
        buf.extend(bytemuck::cast_slice::<f32, u8>(&[
            x, -1., z, end, -1., 0., end, 1., 0., x, 1., z,
        ]));
        buf.extend(bytemuck::cast_slice::<[f32; 3], u8>(&[n; 4]));
        buf.extend(bytemuck::cast_slice::<f32, u8>(&[
            0., 0., 1., 0., 1., 1., 0., 1.,
        ]));
        buf.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2, 0, 2, 3]));
    }
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    let mut doc = crate::native::decode(&buf, &textures)?;
    let mut native = doc.native_snapshot().context("缺少原生快照")?;
    native.set_surface(
        0,
        "lamp",
        rayweft_material_api::Settings {
            base: [0.25, 0.25, 0.25, 1.],
            double: true,
            rough: 0.8,
            emission: [1., 0., 0.],
            intensity: 12.,
            ..Default::default()
        },
    )?;
    let mut camera = Orbit::fit(Vec3::splat(-1.), Vec3::ONE, 1.);
    camera.orient(0., 0.);
    let mut trace = Trace::open_lit(
        crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
        Path::new("./corner.skp"),
        camera,
        [160, 160],
        Some(&native),
        Illumination::UniformSky(0.),
    )?;
    let panel = doc
        .world
        .query_filtered::<(bevy_ecs::entity::Entity, &crate::native::Label), With<Geometry>>()
        .iter(&doc.world)
        .find(|(_, label)| &*label.0 == "panel")
        .map(|(id, _)| id)
        .context("缺少灯板")?;
    let hidden = Visibility::mounted(Vec::new(), Arc::new(HashSet::from([panel])), true);
    let region = |rgb: &[f32], start: usize| -> f32 {
        let mut sum = 0.;
        for i in 0..400 {
            sum += rgb[3 * ((60 + i / 10) * 160 + start + i % 10)];
        }
        sum / 400.
    };
    let measure = |trace: &mut Trace, snapshot: Option<&Visibility>| -> Result<[f32; 2]> {
        for i in 0..48 {
            trace.update(camera, [160, 160])?;
            trace.sync_camera_clips(doc.world.id(), snapshot)?;
            let mut reset = None;
            trace
                .core
                .render_with_inputs(1, None, |_, frame| reset = Some(frame.reset));
            assert_eq!(reset, Some(i == 0), "第 {i} 帧历史状态不对");
        }
        let rgb = trace.core.read_hdr()?;
        Ok([region(&rgb, 44), region(&rgb, 79)])
    };
    let full = measure(&mut trace, None)?;
    // 只隐藏发光几何：接收墙也应变暗，证明不是只裁主光线或只藏灯板本身。
    let off = measure(&mut trace, Some(&hidden))?;
    let back = measure(&mut trace, None)?;
    println!("红通道线性均值 [灯板, 接收墙] 原始={full:?} 隐藏={off:?} 恢复={back:?}");
    assert!(full[0] > 1. && full[1] > 1e-4);
    assert!(off[0].abs() < 0.01 * full[0]);
    assert!(
        off[1].abs() < 0.05 * full[1],
        "隐藏的发光体不得继续照亮接收墙"
    );
    assert!((back[0] / full[0] - 1.).abs() < 0.08 && (back[1] / full[1] - 1.).abs() < 0.08);
    Ok(())
}

#[test]
#[ignore = "需要硬件光追"]
fn hidden_lamp_stops_lighting_without_touching_parameters() -> Result<()> {
    use crate::camera::Orbit;
    use crate::clipping::Visibility;
    use crate::light_rig::Rig;
    use crate::trace::{Illumination, RigLight};
    use bevy_ecs::prelude::With;
    use glam::{Mat4, Vec3};
    use std::collections::HashSet;
    use std::sync::Arc;
    let header = serde_json::to_vec(&json!({
        "nodes":[{"name":"wall","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0}],
        "materials":[{"name":"wall","double":true,"color":[0.5,0.5,0.5,1]}],
        "images":0,"meshes":1
    }))?;
    let mut buf = b"RWAS0001".to_vec();
    buf.extend((header.len() as u64).to_le_bytes());
    buf.extend(header);
    buf.extend(bytemuck::cast_slice::<u32, u8>(&[1, 0, 4, 6]));
    buf.extend(bytemuck::cast_slice::<f32, u8>(&[
        -1., -1., 0., 1., -1., 0., 1., 1., 0., -1., 1., 0.,
    ]));
    buf.extend(bytemuck::cast_slice::<[f32; 3], u8>(&[[0., 0., 1.]; 4]));
    buf.extend(bytemuck::cast_slice::<f32, u8>(&[
        0., 0., 1., 0., 1., 1., 0., 1.,
    ]));
    buf.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2, 0, 2, 3]));
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    let mut doc = crate::native::decode(&buf, &textures)?;
    let native = doc.native_snapshot().context("缺少原生快照")?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("rig.json");
    std::fs::write(
        &path,
        json!({"graph":[{"type":"PointLight","name":"lamp","intensity":20.0,"translation":[0.0,0.0,1.0]}]})
            .to_string(),
    )?;
    let rig = Rig::open(&path, dir.path())?;
    // 相机在墙的 +Z 一侧，点光源也在 +Z，正对受光面。
    let camera =
        Orbit::fit(Vec3::splat(-1.), Vec3::ONE, 1.).look_at(Vec3::new(0., 0., 4.), Vec3::ZERO)?;
    let mut trace = Trace::open_lit(
        crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
        dir.path().join("wall.skp").as_path(),
        camera,
        [128, 128],
        Some(&native),
        Illumination::Rig(Arc::new(rig), 0.),
    )?;
    trace.attach_lights(&mut doc.world)?;
    let entity = doc
        .world
        .query_filtered::<bevy_ecs::entity::Entity, With<RigLight>>()
        .single(&doc.world)?;
    let hidden = Visibility::mounted(Vec::new(), Arc::new(HashSet::from([entity])), false);
    let measure = |trace: &mut Trace, snapshot: Option<&Visibility>| -> Result<(f32, bool)> {
        let mut rebuilt = false;
        for i in 0..48 {
            trace.update(camera, [128, 128])?;
            let changed = trace.sync_camera_clips(doc.world.id(), snapshot)?;
            if i == 0 {
                rebuilt = changed;
            }
            let mut reset = None;
            trace
                .core
                .render_with_inputs(1, None, |_, frame| reset = Some(frame.reset));
            assert_eq!(reset, Some(i == 0), "第 {i} 帧历史状态不对");
        }
        let rgb = trace.core.read_hdr()?;
        let pixels = rgb.as_chunks::<3>().0;
        let mean = pixels.iter().map(|p| p[0]).sum::<f32>() / pixels.len() as f32;
        Ok((mean, rebuilt))
    };
    let (lit, _) = measure(&mut trace, None)?;
    let (dark, rebuilt) = measure(&mut trace, Some(&hidden))?;
    let (again, _) = measure(&mut trace, None)?;
    assert!(lit > 1e-3, "灯应照亮墙：{lit}");
    assert!(dark < lit * 0.02, "隐藏灯具不得继续照明：{lit} → {dark}");
    assert!(
        (again / lit - 1.).abs() < 0.08,
        "恢复后照明应复原：{lit} → {again}"
    );
    assert!(!rebuilt, "原地隐藏灯具不需要重建场景");
    assert!(
        !doc.world
            .get::<crate::transforms::lights::Lamp>(entity)
            .context("灯具缺少参数")?
            .changed()
    );
    assert!(
        doc.world.get::<RigLight>(entity).is_some(),
        "显隐不得解除灯具绑定"
    );
    Ok(())
}
