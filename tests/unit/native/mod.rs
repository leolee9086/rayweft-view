use super::*;
fn decode(bytes: &[u8]) -> Result<Document> {
    super::decode(
        bytes,
        &crate::texture_plugins::Catalog::discover().snapshot()?,
    )
}
#[test]
#[ignore = "需要硬件光追"]
fn photometric_receiver_motion() -> Result<()> {
    use crate::{
        camera::Orbit,
        trace::{Illumination, RigLight, Trace},
        transforms::Transforms,
    };
    use glam::Vec3;
    let header = serde_json::to_vec(&serde_json::json!({"nodes":[
            {"name":"scene","matrix":Mat4::IDENTITY.to_cols_array(),"children":[1,2,5]},
            {"name":"wall","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0},
            {"name":"fixture","matrix":Mat4::IDENTITY.to_cols_array(),"children":[3,4]},
            {"name":"shade","matrix":Mat4::from_scale_rotation_translation(Vec3::splat(0.035),glam::Quat::IDENTITY,Vec3::new(-0.5,0.4,0.4)).to_cols_array(),"mesh":0},
            {"name":"bulb","matrix":Mat4::from_scale_rotation_translation(Vec3::splat(0.02),glam::Quat::IDENTITY,Vec3::new(-0.5,0.4,0.45)).to_cols_array(),"mesh":1},
            {"name":"empty","matrix":Mat4::IDENTITY.to_cols_array()}],
            "materials":[{"name":"diffuse","double":true,"color":[0.5,0.5,0.5,1]},{"name":"bulb","double":true,"color":[1,1,1,1]}],"images":0,"meshes":2}))?;
    let mut buf = b"RWAS0001".to_vec();
    buf.extend((header.len() as u64).to_le_bytes());
    buf.extend(header);
    for material in 0..2u32 {
        buf.extend(bytemuck::cast_slice::<u32, u8>(&[1, material, 4, 6]));
        buf.extend(bytemuck::cast_slice::<f32, u8>(&[
            -2., -2., 0., 2., -2., 0., 2., 2., 0., -2., 2., 0.,
        ]));
        buf.extend(bytemuck::cast_slice::<[f32; 3], u8>(&[[0., 0., 1.]; 4]));
        buf.extend([0u8; 32]);
        buf.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2, 0, 2, 3]));
    }
    let mut doc = decode(&buf)?;
    let mut native = doc.native_snapshot().unwrap();
    native.set_surface(
        1,
        "bulb",
        rayweft_material_api::Settings {
            emission: [1., 0., 0.],
            intensity: 2.,
            double: true,
            ..Default::default()
        },
    )?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("rig.json");
    std::fs::write(
        dir.path().join("wall.ies"),
        "IESNA:LM-63-2002\nTILT=NONE\n1 1000 1 3 3 1 2 0 0 0\n1 1 10\n0 90 180\n0 90 180\n100 25 0 100 50 0 100 75 0\n",
    )?;
    std::fs::write(&path,serde_json::json!({"graph":[{"type":"PhotometricLight","profile":"wall.ies","translation":[-0.5,0,0.35],"intensity":0.01}]}).to_string())?;
    let rig = crate::light_rig::Rig::open(&path, dir.path())?;
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::Z * 2., Vec3::ZERO)?
        .with_vertical_fov(53.13)?;
    let mut trace = Trace::open_lit(
        crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
        &dir.path().join("wall.skp"),
        cam,
        [128, 128],
        Some(&native),
        Illumination::Rig(Arc::new(rig), 0.),
    )?;
    trace.attach_lights(&mut doc.world)?;
    let w = &mut doc.world;
    let id = w
        .query_filtered::<bevy_ecs::entity::Entity, bevy_ecs::prelude::With<RigLight>>()
        .single(w)?;
    // 与视口命令共用保持世界位姿的挂接事务。
    let rows = trace.transform_page(w, 0)?;
    assert!(
        rows.iter()
            .any(|n| n.name.as_deref() == Some("empty") && n.kind == "group")
    );
    let group = rows
        .iter()
        .find(|n| n.name.as_deref() == Some("fixture"))
        .unwrap();
    assert_eq!(group.kind, "group");
    trace.reparent_entity(
        &Transforms,
        w,
        &id.to_bits().to_string(),
        Some(&group.entity),
    )?;
    let children = |w: &mut bevy_ecs::world::World, trace: &Trace| -> Result<Vec<_>> {
        Ok(trace
            .transform_page(w, 0)?
            .into_iter()
            .filter(|n| n.parent.as_ref() == Some(&group.entity))
            .collect())
    };
    let before = children(w, &trace)?;
    assert_eq!(before.len(), 3);
    // 投影视野宽 2m，左右落点分别是第 32 和 96 列。
    // 在光追提交的第一帧检查历史，避免等数十帧以后旧光斑自然褪去而误判。
    let render_reset = |trace: &mut Trace| {
        let mut reset = false;
        trace
            .core
            .render_with_inputs(1, None, |_, frame| reset = frame.reset);
        reset
    };
    let measure = |trace: &mut Trace, light_changed: bool| -> Result<[f32; 2]> {
        let reset = render_reset(trace);
        if light_changed {
            assert!(reset, "灯具变换后第一帧仍在复用旧照明");
        }
        for _ in 1..24 {
            trace.core.render(1, |_, _| {});
        }
        let im = trace.snapshot()?;
        Ok([32, 96].map(|cx| {
            let mut sum = 0u32;
            for y in 56..72 {
                for x in cx - 8..cx + 8 {
                    sum += im.get_pixel(x, y)[1] as u32;
                }
            }
            sum as f32 / 256.
        }))
    };
    let a = measure(&mut trace, false)?;
    // 只滚转镜头，灯光、几何、眼点和目标点均相同；亮区应从左移至右。
    let rolled = cam.with_pose(
        cam.eye(),
        glam::Quat::from_rotation_z(std::f32::consts::PI),
        cam.distance(),
    )?;
    trace.update(rolled, [128, 128])?;
    let upside = measure(&mut trace, false)?;
    println!("camera roll before={a:?} after={upside:?}");
    assert!(upside[1] > upside[0] * 4. && (a[0] - upside[1]).abs() < 5.);
    trace.update(cam, [128, 128])?;
    trace.attach_camera(w, cam)?;
    let camera = trace
        .transform_page(w, 0)?
        .into_iter()
        .find(|r| r.kind == "camera")
        .unwrap();
    let mut live = cam;
    trace.edit_entity(
        &Transforms,
        w,
        &camera.entity,
        crate::transforms::PoseEdit {
            position: None,
            rotate_deg: Some([0., 0., 180.]),
            scale_by: None,
        },
    )?;
    assert!(trace.pull_camera(w, &mut live)?);
    trace.update(live, [128, 128])?;
    let image = measure(&mut trace, false)?;
    assert!(image[1] > 4. * image[0]);
    let ids = Transforms.undo(w)?;
    trace.sync_transforms(w, &ids)?;
    trace.pull_camera(w, &mut live)?;
    trace.reparent_entity(&Transforms, w, &camera.entity, Some(&group.entity))?;
    trace.translate_entity(&Transforms, w, &group.entity, [0.4, 0., 0.])?;
    trace.pull_camera(w, &mut live)?;
    assert!((live.eye().x - 0.4).abs() < 1e-5);
    for _ in 0..5 {
        live.pan(4., 0., 128.);
        trace.navigation(&Transforms, w, live)?;
    }
    let ids = Transforms.undo(w)?;
    trace.sync_transforms(w, &ids)?;
    trace.pull_camera(w, &mut live)?;
    assert!((live.eye().x - 0.4).abs() < 1e-5);
    for _ in 0..2 {
        let ids = Transforms.undo(w)?;
        trace.sync_transforms(w, &ids)?;
        trace.pull_camera(w, &mut live)?;
    }
    assert!(live.eye().abs_diff_eq(cam.eye(), 1e-5));
    trace.update(live, [128, 128])?;
    println!("ECS camera roll={image:?} follow + navigation undo ok");
    let selection = [group.entity.clone(), id.to_bits().to_string()];
    if std::env::var_os("RAYWEFT_MOTION_COST").is_some() {
        use std::time::Instant;
        trace.start_world_drag(&Transforms, w, &selection)?;
        let mut commit = Vec::new();
        let mut render = Vec::new();
        for i in 1..=132 {
            let x = (i % 60) as f32 / 60.;
            let start = Instant::now();
            assert_eq!(
                trace.drag_world(&Transforms, w, [x, 0., 0.], None)?,
                (3, false)
            );
            let submitted = start.elapsed();
            trace.core.render(1, |_, _| {});
            let _ = trace.snapshot()?;
            if i > 12 {
                commit.push(submitted.as_micros());
                render.push((start.elapsed() - submitted).as_micros());
            }
        }
        commit.sort_unstable();
        render.sort_unstable();
        println!(
            "motion commit_us={}/{} render_readback_us={}/{}",
            commit[60], commit[113], render[60], render[113]
        );
        trace.drag_world(&Transforms, w, [0.; 3], Some(false))?;
    }
    trace.start_world_drag(&Transforms, w, &selection)?;
    assert_eq!(
        trace.drag_world(&Transforms, w, [0.25, 0., 0.], None)?,
        (3, false)
    );
    assert_eq!(
        trace.drag_world(&Transforms, w, [0.; 3], Some(false))?,
        (3, false)
    );
    trace.start_world_drag(&Transforms, w, &selection)?;
    assert_eq!(
        trace.drag_world(&Transforms, w, [0.5, 0., 0.], None)?,
        (3, false)
    );
    let forward = trace.drag_world(&Transforms, w, [1., 0., 0.], Some(true))?;
    let moved = children(w, &trace)?;
    for old in &before {
        let new = moved.iter().find(|n| n.entity == old.entity).unwrap();
        assert_eq!(old.local_matrix, new.local_matrix);
        assert_eq!(new.world_position[0], old.world_position[0] + 1.);
    }
    let b = measure(&mut trace, true)?;
    let ids = Transforms.undo(w)?;
    let reverse = trace.sync_transforms(w, &ids)?;
    let restored = measure(&mut trace, true)?;
    println!("IES receiver A={a:?} B={b:?} undo={restored:?} commits={forward:?}/{reverse:?}");
    assert!(a[0] > a[1] + 20. && b[1] > b[0] + 20.);
    assert!((0..2).all(|i| (a[i] - restored[i]).abs() < 5.));
    assert_eq!([forward, reverse], [(3, false); 2]);
    let after = children(w, &trace)?;
    for old in before {
        assert_eq!(
            after
                .iter()
                .find(|n| n.entity == old.entity)
                .unwrap()
                .world_position,
            old.world_position
        );
    }
    // 光轴、位置保持原样；旋转半圈应交换 IES 两侧的远端响应。
    let spin = trace.edit_entity(
        &Transforms,
        w,
        &id.to_bits().to_string(),
        crate::transforms::PoseEdit {
            position: None,
            rotate_deg: Some([0., 0., 180.]),
            scale_by: Some([2., 3., 4.]),
        },
    )?;
    let rotated = measure(&mut trace, true)?;
    println!("IES half-turn={rotated:?} commit={spin:?}");
    assert_eq!(spin, (1, false));
    assert!(rotated[1] > a[1] + 8. && (rotated[1] - b[0]).abs() < 5.);
    assert!((rotated[0] - a[0]).abs() < 5.);
    // 撤销子灯旋转和初始重挂，确认脱离后可重做。
    for _ in 0..2 {
        let ids = Transforms.undo(w)?;
        trace.sync_transforms(w, &ids)?;
    }
    assert_eq!(children(w, &trace)?.len(), 2);
    let ids = Transforms.redo(w)?;
    assert_eq!(trace.sync_transforms(w, &ids)?, (0, false));
    assert_eq!(children(w, &trace)?.len(), 3);
    // 移走组合仅剩的两个网格，确保单独的灯具仍可支撑祖先索引。
    for row in children(w, &trace)?
        .into_iter()
        .filter(|row| row.kind == "mesh")
    {
        trace.reparent_entity(&Transforms, w, &row.entity, None)?;
    }
    let visible = |trace: &Trace, w: &mut bevy_ecs::world::World| -> Result<bool> {
        Ok(trace
            .transform_page(w, 0)?
            .iter()
            .any(|row| row.entity == group.entity))
    };
    assert!(visible(&trace, w)?);
    trace.reparent_entity(&Transforms, w, &id.to_bits().to_string(), None)?;
    assert!(!visible(&trace, w)?);
    let ids = Transforms.undo(w)?;
    trace.sync_transforms(w, &ids)?;
    assert!(visible(&trace, w)?);

    // 再次提交同一盏灯、仅移动灯罩，都不能丢掉已积累的画面。
    render_reset(&mut trace);
    assert_eq!(trace.sync_transforms(w, &[id, id])?, (0, false));
    assert!(!render_reset(&mut trace));
    let shade = rows
        .iter()
        .find(|n| n.name.as_deref() == Some("shade"))
        .unwrap();
    assert_eq!(
        trace.translate_entity(&Transforms, w, &shade.entity, [0., 0.4, 0.4])?,
        (1, false)
    );
    assert!(!render_reset(&mut trace));
    // 冻结组合移动后的真实 IES，再把它停放。原灯组文件仍在左侧，不可用于替代当前照明。
    trace.translate_entity(&Transforms, &mut doc.world, &group.entity, [1., 0., 0.])?;
    let moved = trace.freeze_scene(&mut doc, &path)?;
    let sync = |trace: &mut Trace, w: &mut bevy_ecs::world::World, change| {
        let crate::transforms::SceneChange::Branch(ids, present) = change else {
            anyhow::bail!("需要分支变更");
        };
        trace.sync_presence(w, &ids, present)
    };
    Transforms.delete_branch(&mut doc.world, id, |w, c| sync(&mut trace, w, c))?;
    let hidden = trace.freeze_scene(&mut doc, &path)?;
    Transforms.replay_with(&mut doc.world, false, |w, c| sync(&mut trace, w, c))?;
    let stop = std::sync::atomic::AtomicBool::new(false);
    for (frozen, visible) in [(moved, true), (hidden, false)] {
        let (mut split, _) = frozen.evaluate(doc.world.id(), true, None, &stop)?.open(
            trace.core.g.for_scene(),
            cam,
            [128, 128],
            &stop,
        )?;
        let values = measure(&mut split, true)?;
        println!("冻结 IES 可见={visible} 接收墙 {values:?}");
        if visible {
            assert!(values[1] > values[0] + 20.);
        } else {
            assert!(values[1] < b[1] * 0.5);
        }
    }
    assert!(doc.world.get::<RigLight>(id).is_some());
    Ok(())
}
// 左侧斜灯板和右侧漫反射墙分区采样，避免只测到灯板本身。
fn lamp_scene() -> Result<(
    Document,
    Snapshot,
    crate::camera::Orbit,
    crate::trace::Trace,
)> {
    use crate::{camera::Orbit, trace::Trace};
    let header = serde_json::to_vec(
        &serde_json::json!({"nodes":[{"name":"room","matrix":Mat4::IDENTITY.to_cols_array(),"children":[1,2]},{"name":"panel","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0},{"name":"receiver","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":1}],"materials":[{"name":"lamp","double":true,"color":[0.25,0.25,0.25,1]},{"name":"wall","double":true,"color":[0.45,0.45,0.45,1]}],"images":0,"meshes":2}),
    )?;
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
    let mut doc = decode(&buf)?;
    let mut native = doc.native_snapshot().unwrap();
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
    let mut camera = Orbit::fit(glam::Vec3::splat(-1.), glam::Vec3::ONE, 1.);
    camera.orient(0., 0.);
    let t = Trace::open_lit(
        crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
        std::path::Path::new("./corner.skp"),
        camera,
        [160, 160],
        Some(&native),
        crate::trace::Illumination::UniformSky(0.),
    )?;
    Ok((doc, native, camera, t))
}

// 每次都读同一块接收墙。该区域没有相机直见的发射三角形。
const WALL_X: usize = 79;

// 按同一顺序保留 10 × 40 个线性红通道样本，便于逐像素比较相邻帧。
fn region_red(rgb: &[f32], start: usize) -> [f32; 400] {
    std::array::from_fn(|i| rgb[3 * ((60 + i / 10) * 160 + start + i % 10)])
}

fn lamp_regions(rgb: &[f32]) -> [f32; 2] {
    [44, WALL_X].map(|start| region_red(rgb, start).iter().sum::<f32>() / 400.)
}

mod animated_emission;
mod camera_clips;
mod physical_slice;

#[test]
#[ignore = "需要硬件光追"]
fn near_plane_keeps_emitter_and_resets_history_once() -> Result<()> {
    let (_doc, _native, camera, mut trace) = lamp_scene()?;
    // 灯板从墙面向镜头倾斜一米。只留墙前 5 厘米，左侧采样区看不见灯板，
    // 右侧接收墙在黑天环境仍应得到同等照明，不能用移除网格来实现裁切。
    let clipped = camera.with_near_clip(camera.distance() - 0.05)?;
    let mut measure = |cam| -> Result<[f32; 2]> {
        for expect_reset in [true, false] {
            trace.update(cam, [160, 160])?;
            let mut reset = None;
            trace
                .core
                .render_with_inputs(1, None, |_, frame| reset = Some(frame.reset));
            assert_eq!(reset, Some(expect_reset));
        }
        for _ in 2..48 {
            trace.core.render(1, |_, _| {});
        }
        Ok(lamp_regions(&trace.core.read_hdr()?))
    };
    let before = measure(camera)?;
    let cut = measure(clipped)?;
    let after = measure(camera)?;
    println!("红通道线性均值 [灯板, 接收墙] 原始={before:?} 近裁={cut:?} 恢复={after:?}");
    assert!(before[0] > 1. && before[1] > 1e-4);
    assert!(cut[0].abs() < before[0] * 0.01);
    assert!((cut[1] / before[1] - 1.).abs() < 0.08);
    for i in 0..2 {
        assert!((after[i] / before[i] - 1.).abs() < 0.08);
    }
    Ok(())
}

#[test]
#[ignore = "需要硬件光追"]
fn emission_receiver() -> Result<()> {
    use crate::{materials::Bridge, trace::Trace};
    use rayweft_material_api::{Edit, MaterialService};
    let (mut doc, native, camera, mut t) = lamp_scene()?;
    // 仅有几何灯板。读曝光前线性 HDR，避开灯板与接收墙的接缝。
    // 诊断只改变最后一次撤销的历史标志；对照两次运行保持相同帧序。
    let probe = std::env::var("RAYWEFT_EMISSION_PROBE").ok();
    let measure = |t: &mut Trace| -> Result<[f32; 2]> {
        let mut last = [0.; 2];
        let mut tail = 0.;
        let mut curve = Vec::new();
        for frame in 1..=48 {
            let reuse = t.core.light_reuse;
            if frame == 1 && probe.as_deref() == Some("one-frame") {
                t.core.light_reuse = false;
            }
            t.core.render(1, |_, _| {});
            t.core.light_reuse = reuse;
            let checkpoint = matches!(frame, 1 | 4 | 16 | 32 | 48);
            if frame != 48 && (probe.is_none() || (!checkpoint && frame <= 32)) {
                continue;
            }
            let rgb = t.core.read_hdr()?;
            last = lamp_regions(&rgb);
            if checkpoint {
                curve.push(last[1]);
            }
            if frame > 32 {
                tail += last[1];
            }
        }
        if probe.is_some() {
            println!("wall@1/4/16/32/48 {curve:?} mean33-48={:.6}", tail / 16.);
        }
        Ok(last)
    };
    let initial = measure(&mut t)?;
    let b = Bridge::default();
    b.start(1, &mut doc.world, &mut t)?;
    let mut r = b.snapshot().unwrap().entries[0].recipe.clone();
    r.settings.emission = [1., 0., 0.];
    let mut samples = vec![];
    for power in [0., 6., 12., 0.] {
        r.settings.intensity = power;
        b.execute(
            1,
            &mut doc.world,
            &mut t,
            Edit::Replace(0, Box::new(r.clone())),
        )?;
        samples.push(measure(&mut t)?);
    }
    let path = std::path::Path::new("./corner.skp");
    t.reopen_lit(
        path,
        camera,
        [160, 160],
        Some(&native),
        crate::trace::Illumination::UniformSky(0.),
    )?;
    let reopened = measure(&mut t)?;
    println!(
        "linear red [lamp,wall] initial={initial:?} dynamic 0/6/12/0={samples:?} reopened={reopened:?}"
    );
    for k in 0..2 {
        let reference = samples[2][k];
        assert!(reference > 1e-4);
        assert!(samples[0][k].abs() < reference * 0.01 && samples[3][k].abs() < reference * 0.01);
        assert!((samples[1][k] / reference - 0.5).abs() < 0.05);
        for value in [initial[k], reopened[k]] {
            assert!((value / reference - 1.).abs() < 0.08);
        }
    }
    // 单独移动灯板，墙与机位不动；沿 Y 压缩，发光面积减为四分之一。
    use crate::transforms::{PoseEdit, Transforms};
    let entity = t
        .transform_page(&mut doc.world, 0)?
        .into_iter()
        .find(|v| v.name.as_deref() == Some("panel"))
        .unwrap()
        .entity;
    let mut states = Vec::new();
    let mut references = Vec::new();
    for edit in [
        Some(PoseEdit {
            position: Some([-1., 0., 0.]),
            rotate_deg: None,
            scale_by: None,
        }),
        None,
        Some(PoseEdit {
            position: None,
            rotate_deg: None,
            scale_by: Some([1., 0.25, 1.]),
        }),
        None,
    ] {
        let status = if let Some(edit) = edit {
            t.edit_entity(&Transforms, &mut doc.world, &entity, edit)?
        } else {
            let ids = Transforms.undo(&mut doc.world)?;
            t.sync_transforms(&doc.world, &ids)?
        };
        if states.len() == 3 && probe.as_deref() == Some("reset") {
            t.core.reset_history();
        }
        if states.len() == 3
            && let Some(mode @ ("no-reuse" | "no-light" | "no-indirect")) = probe.as_deref()
        {
            println!(
                "before: light_reuse={}, indirect_reuse={}",
                t.core.light_reuse, t.core.indirect_reuse
            );
            if mode != "no-indirect" {
                t.core.light_reuse = false;
            }
            if mode != "no-light" {
                t.core.indirect_reuse = false;
            }
        }
        let live = measure(&mut t)?;
        if edit.is_some() {
            // 保留现场的连贯编辑历史；动态序列结束后才重建参考场景。
            let mut snapshot = doc.native_snapshot().unwrap();
            snapshot.surfaces = native.surfaces.clone();
            references.push(snapshot);
        }
        states.push((status, live));
    }
    println!("panel move,undo,quarter,undo: {states:?}");
    // 旧直接光历史跨越面积突变时，撤销后第 48 帧仍偏暗约 4%。
    assert!((states[3].1[1] / reopened[1] - 1.).abs() < 0.025);
    for (reference, (_, live)) in references.iter().zip(states.iter().step_by(2)) {
        t.reopen_lit(
            path,
            camera,
            [160, 160],
            Some(reference),
            crate::trace::Illumination::UniformSky(0.),
        )?;
        let fresh = measure(&mut t)?;
        println!(
            "fresh={fresh:?} wall_delta={:.3}%",
            100. * (live[1] / fresh[1] - 1.)
        );
        assert!((live[1] / fresh[1] - 1.).abs() < 0.08);
    }
    for (i, (status, live)) in states.iter().enumerate() {
        assert_eq!(*status, (1, false));
        if i % 2 == 0 {
            assert!(live[1] < reopened[1] * 0.75 && live[1] > 0.);
        } else {
            assert!((live[1] / reopened[1] - 1.).abs() < 0.08);
        }
    }
    Ok(())
}
#[test]
fn explicit_scene_roots_are_disjoint_and_complete() -> Result<()> {
    use serde_json::{Value, json};
    let original = fixture();
    let size = u64::from_le_bytes(original[8..16].try_into()?) as usize;
    let mut h: Value = serde_json::from_slice(&original[16..16 + size])?;
    let build = |h: &Value| -> Result<Document> {
        let mut data = b"RWAS0001".to_vec();
        let json = serde_json::to_vec(h)?;
        data.extend((json.len() as u64).to_le_bytes());
        data.extend(json);
        data.extend(&original[16 + size..]);
        decode(&data)
    };
    // 单根旧消息保持兼容；同一子节点不能既有父级又是显式根。
    assert!(build(&h).is_ok());
    h["roots"] = json!([0, 1]);
    assert!(build(&h).is_err());
    h["nodes"][0]["children"] = json!([]);
    let mut doc = build(&h)?;
    assert_eq!(crate::hierarchy::Trees.get(&mut doc.world).roots.len(), 2);
    for roots in [json!([]), json!([0]), json!([0, 0, 1]), json!([0, 1, 2])] {
        h["roots"] = roots;
        assert!(build(&h).is_err());
    }
    Ok(())
}

fn fixture() -> Vec<u8> {
    let header=serde_json::to_vec(&serde_json::json!({"nodes":[{"name":"root","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0,"children":[1]},{"name":"child","matrix":Mat4::from_translation(glam::Vec3::X).to_cols_array(),"mesh":0}],"materials":[{"name":"m","double":true,"color":[1,1,1,1]}],"images":0,"meshes":1})).unwrap();
    let mut bytes = b"RWAS0001".to_vec();
    bytes.extend((header.len() as u64).to_le_bytes());
    bytes.extend(header);
    bytes.extend(bytemuck::cast_slice::<u32, u8>(&[1, 0, 3, 3]));
    bytes.extend(bytemuck::cast_slice::<f32, u8>(&[
        0., 0., 0., 1., 0., 0., 0., 1., 0.,
    ]));
    bytes.extend([0u8; 60]);
    bytes.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2]));
    bytes
}
#[test]
fn plugin_policy_does_not_invalidate_native_cache() -> Result<()> {
    let mut bytes = fixture();
    let slot = bytes
        .windows(10)
        .position(|s| s == br#""images":0"#)
        .unwrap();
    bytes[slot + 9] = b'1';
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(1, 1).write_to(&mut png, image::ImageFormat::Png)?;
    bytes.extend((png.get_ref().len() as u64).to_le_bytes());
    bytes.extend(png.into_inner());
    let catalog = crate::texture_plugins::Catalog::from_plugins(
        inventory::iter::<crate::texture_plugins::Plugin>,
    )?;
    let old = catalog.snapshot()?;
    catalog.set_enabled("image/png", false)?;
    let err = super::decode(&bytes, &catalog.snapshot()?)
        .err()
        .context("禁用开关失效")?;
    assert!(err.is::<TextureError>() && format!("{err:#}").contains("已禁用"));
    assert!(!catalog.active("image/png"));
    assert_eq!(super::decode(&bytes, &old)?.images.len(), 1);
    assert!(catalog.active("image/png"));
    Ok(())
}
#[test]
fn standard_roundtrip() -> Result<()> {
    use crate::{
        archive::{Contents, Export, Usd, load_material},
        import::ModelFormat,
    };
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("材质.mtlx");
    let mut r = rayweft_material_api::Recipe::default();
    r.settings.degrees = 27.;
    r.settings.intensity = 22.;
    r.settings.repeat = [4., 5.];
    let image = Arc::new(image::RgbaImage::from_pixel(
        2,
        3,
        image::Rgba([10, 20, 30, 40]),
    ));
    r.maps.fill(Some(image.clone()));
    let contents = Contents {
        enabled: true,
        items: vec![(0, "墙面".into(), r.clone())],
    };
    let mut doc = decode(&fixture())?;
    let mat = Export::capture(&mut doc.world, contents.clone(), false)?;
    mat.save(&path)?;
    assert!(mat.save(&path).is_err());
    let restored = load_material(&path)?;
    assert_eq!(restored.settings, r.settings);
    assert_eq!(restored.maps[7].as_ref(), Some(&image));
    assert!(Arc::ptr_eq(
        restored.maps[0].as_ref().unwrap(),
        restored.maps[7].as_ref().unwrap()
    ));
    let model = Export::capture(&mut doc.world, contents, true)?;
    for ext in ["usda", "usd", "usdc", "usdz"] {
        let p = dir.path().join(format!("场景.{ext}"));
        model.save(&p)?;
        let mut reopened = Usd.open(&p)?;
        assert!(reopened.views().active().is_none());
        assert!(reopened.views().shots().is_empty());
        let data = reopened.extract()?;
        assert_eq!(data.transforms.len(), 2);
        assert_eq!(data.vertices.len(), 3);
        let result = &reopened.world.resource::<Contents>().items[0].2;
        assert_eq!(result.settings, r.settings);
        assert_eq!(result.maps, r.maps);
        assert!(Arc::ptr_eq(
            reopened.images[&0].pixels(),
            result.maps[0].as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            result.maps[0].as_ref().unwrap(),
            result.maps[7].as_ref().unwrap()
        ));
    }
    if let Some(dst) = std::env::var_os("RAYWEFT_TEST_EXPORT_DIR") {
        std::fs::rename(dir.path(), dst)?;
    }
    Ok(())
}
#[test]
fn bookmark_clip_paths_roundtrip_and_remap_per_append() -> Result<()> {
    use crate::{
        archive::{Contents, Export, Usd},
        camera::{ClipSet, Orbit},
        clipping::{ClipVolume, Visibility},
        import::ModelFormat,
        transforms::{
            CameraEdit, Transforms,
            clips::{Clip, clip},
        },
    };
    use glam::Vec3;
    let dir = tempfile::tempdir()?;
    let mut doc = decode(&fixture())?;
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
    Transforms.attach_camera(&mut doc.world, cam);
    let mut make = |d: f32| {
        let config = Clip {
            shape: ClipVolume::behind(d),
            filter: Default::default(),
            enabled: true,
        };
        Transforms
            .create_clip(&mut doc.world, "同名", Mat4::IDENTITY, config, |_, _| {
                Ok(())
            })
            .map(|v| v.0)
    };
    let first = make(1.)?;
    let second = make(3.)?;
    let deleted = make(4.)?;
    doc.views_mut().remember(cam, 1.5)?;
    for ids in [vec![deleted], vec![first, second], vec![first]] {
        let set = ClipSet::only(&doc.world, ids)?;
        Transforms.edit_camera(&mut doc.world, CameraEdit::Clips(set))?;
        doc.views_mut().remember(cam, 1.5)?;
    }
    Transforms.delete_branch(&mut doc.world, deleted, |_, _| Ok(()))?;
    let contents = Contents {
        enabled: true,
        items: vec![(0, "墙面".into(), Default::default())],
    };
    let snapshot = Export::capture(&mut doc.world, contents, true)?;
    for ext in ["usda", "usdc", "usd", "usdz"] {
        let path = dir.path().join(format!("机位引用.{ext}"));
        snapshot.save(&path)?;
        let mut opened = Usd.open(&path)?;
        let views = opened.views();
        assert!(views.shot(1)?.clips().ids().is_none());
        assert_eq!(views.shot(2)?.clips().ids(), Some([].as_slice()));
        let pair = views.shot(3)?;
        assert_eq!(pair.clips().ids().unwrap().len(), 2);
        let single = views.shot(4)?;
        let id = single.clips().ids().unwrap()[0];
        assert!(pair.clips().includes(id));
        assert_eq!(views.current_clips(), single.clips());
        assert_eq!(
            clip(&opened.world, id).unwrap().shape,
            ClipVolume::behind(1.)
        );
        assert_eq!(opened.world.resource::<Visibility>().boxes().len(), 1);
        // 离线按编号导出只取该书签快照，不改写活动相机或后续导出的名单。
        assert!(opened.shot_visibility(Some(2))?.unwrap().is_empty());
        assert_eq!(opened.shot_visibility(Some(3))?.unwrap().boxes().len(), 2);
        assert_eq!(opened.shot_visibility(None)?.unwrap().boxes().len(), 1);
        if ext == "usda" {
            let text = std::fs::read_to_string(&path)?;
            let broken = dir.path().join("断链.usda");
            std::fs::write(
                &broken,
                text.replacen(
                    "rayweft:clips = [</Model/Nodes/",
                    "rayweft:clips = [</Model/Gone/",
                    1,
                ),
            )?;
            let error = Usd.open(&broken).err().context("未拒绝悬空机位引用")?;
            assert!(format!("{error:#}").contains("/Model/Gone/"));
            for index in [8, 12] {
                let src = Usd.open(&path)?;
                let local = src.views().shot(4)?.clips().ids().unwrap()[0];
                let entity = src.views().numbered(4)?.id;
                let mapping = opened.append(src)?;
                assert_eq!(opened.views().shots().len(), index);
                assert_eq!(opened.views().numbered(index)?.id, mapping[&entity]);
                let shot = opened.views().shot(index)?;
                assert_eq!(shot.clips().ids(), Some([mapping[&local]].as_slice()));
                assert_ne!(mapping[&local], id);
                assert_eq!(opened.views().current_clips(), single.clips());
            }
        }
    }
    Ok(())
}

#[test]
fn bookmark_is_one_editable_leaf_through_history_and_exchange() -> Result<()> {
    use crate::{
        archive::{Contents, Export, Usd},
        camera::Orbit,
        hierarchy::Trees,
        import::ModelFormat,
        transforms::{CameraEdit, Transforms},
    };
    use glam::{Mat4, Quat, Vec3};
    let mut doc = decode(&fixture())?;
    let original = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5).with_pose(
        Vec3::Y,
        Quat::from_rotation_z(0.6),
        2.,
    )?;
    let group = Transforms.group(&mut doc.world, None, "轨道")?;
    doc.views_mut().remember(original, 1.5)?;
    let id = doc.views().numbered(1)?.id;
    Transforms.replay_with(&mut doc.world, false, |_, _| Ok(()))?;
    assert!(doc.views().shots().is_empty());
    assert!(!Trees.get(&mut doc.world).nodes.contains_key(&id));
    Transforms.replay_with(&mut doc.world, true, |_, _| Ok(()))?;
    assert_eq!(doc.views().numbered(1)?.id, id);
    Transforms.rename(&mut doc.world, id, "入口特写")?;
    Transforms.reparent(&mut doc.world, id, Some(group))?;
    assert!(
        Transforms
            .group(&mut doc.world, Some(id), "不能挂在机位下")
            .is_err()
    );
    assert!(
        Transforms
            .reparent(&mut doc.world, group, Some(id))
            .is_err()
    );
    let mirrored = Mat4::from_scale(Vec3::new(-1., 1., 1.));
    assert!(
        Transforms
            .edit_local(&mut doc.world, group, mirrored, |_, _| Ok(()))
            .is_err()
    );
    assert!(doc.views().shot(1)?.matches(original));
    let movement = Mat4::from_translation(Vec3::Z * 4.);
    Transforms.edit_local(&mut doc.world, group, movement, |_, _| Ok(()))?;
    let expected = movement * original.world_matrix();
    assert!(doc.views().shot(1)?.matrix().abs_diff_eq(expected, 1e-5));
    Transforms.delete_branch(&mut doc.world, group, |_, _| Ok(()))?;
    assert!(doc.views().shots().is_empty());
    assert!(
        Transforms
            .edit_camera(&mut doc.world, CameraEdit::FromEntity(id))
            .is_err()
    );
    Transforms.replay_with(&mut doc.world, false, |_, _| Ok(()))?;
    assert_eq!(doc.views().numbered(1)?.id, id);
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("父组.usda");
    let contents = Contents {
        enabled: true,
        items: vec![(0, "墙面".into(), Default::default())],
    };
    Export::capture(&mut doc.world, contents, true)?.save(&path)?;
    let mut copy = Usd.open(&path)?;
    let shot = copy.views().numbered(1)?;
    assert_eq!(shot.name, "入口特写");
    assert!(shot.frame()?.matrix().abs_diff_eq(expected, 1e-5));
    let id = shot.id;
    let tree = Trees.get(&mut copy.world);
    assert_eq!(&*tree.nodes[&tree.nodes[&id].parent.unwrap()].name, "轨道");
    assert_eq!(
        tree.nodes
            .values()
            .filter(|n| &*n.name == "入口特写")
            .count(),
        1
    );
    // 旧版没有关联关系，标准 Camera 本身仍可还原为一个可编辑的根。
    let text = std::fs::read_to_string(&path)?;
    let old = text
        .lines()
        .filter(|l| !l.contains("rayweft:node ="))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    assert_ne!(old, text.trim_end());
    let legacy = dir.path().join("旧版.usda");
    std::fs::write(&legacy, old)?;
    let mut migrated = Usd.open(&legacy)?;
    let id = migrated.views().numbered(1)?.id;
    assert!(Trees.get(&mut migrated.world).nodes[&id].parent.is_none());
    assert!(
        migrated
            .views()
            .shot(1)?
            .matrix()
            .abs_diff_eq(expected, 1e-5)
    );
    Ok(())
}

#[test]
fn standard_camera_roundtrip() -> Result<()> {
    use crate::{
        archive::{Contents, Export, Usd},
        camera::Orbit,
        import::ModelFormat,
        transforms::Transforms,
    };
    use glam::{Quat, Vec3};
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let mut doc = decode(&fixture())?;
    let contents = Contents {
        enabled: true,
        items: vec![(0, "墙面".into(), Default::default())],
    };
    let fit = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
    let fit = fit.with_near_clip(1.85)?;
    let cam = fit
        .with_pose(
            Vec3::new(4., 1.2, -2.),
            Quat::from_rotation_y(0.41) * Quat::from_rotation_z(-0.35),
            3.7,
        )?
        .with_focal_mm(35.)?;
    let api = Transforms;
    api.attach_camera(&mut doc.world, cam);
    for i in 1..=12 {
        doc.views_mut()
            .remember(cam.with_vertical_fov(5. + (i - 1) as f32 * 10.)?, 16. / 9.)?;
    }
    assert!(doc.views_mut().remove(0).is_err());
    assert!(doc.views().shot(13).is_err());
    doc.views_mut().remove(12)?;
    doc.views_mut().remember(
        cam.with_vertical_fov(120.)?.with_near_clip(0.012345)?,
        4. / 3.,
    )?;
    let model = Export::capture(&mut doc.world, contents.clone(), true)?;
    doc.views_mut().remove(1)?; // 快照应独立于后续删除。
    for ext in ["usda", "usd", "usdc", "usdz"] {
        let path = dir.path().join(format!("机位.{ext}"));
        model.save(&path)?;
        let mut opened = Usd.open(&path)?;
        let got = opened.views().initial(fit, None)?;
        assert!(cam.world_matrix().abs_diff_eq(got.world_matrix(), 2e-5));
        assert!((got.vertical_fov() - cam.vertical_fov()).abs() < 2e-5);
        assert_eq!(got.distance(), cam.distance());
        assert_eq!(got.near_clip(), 1.85);
        assert_eq!(opened.views().shot(12)?.near_clip(), 0.012345);
        if ext == "usda" {
            let text = std::fs::read_to_string(&path)?;
            let missing = text
                .lines()
                .filter(|line| !line.contains("clippingRange"))
                .collect::<Vec<_>>()
                .join("\n");
            let legacy = dir.path().join("legacy.usda");
            std::fs::write(&legacy, missing)?;
            assert_eq!(
                Usd.open(&legacy)?.views().shot(12)?.near_clip(),
                Orbit::NEAR
            );
            let invalid = dir.path().join("invalid.usda");
            std::fs::write(
                &invalid,
                text.replace("clippingRange = (1.85, 1000000)", "clippingRange = (2, 1)"),
            )?;
            assert!(Usd.open(&invalid).is_err());
        }
        assert_eq!(opened.views().shots().len(), 12);
        for (number, fov) in [(1, 5.), (2, 15.), (10, 95.), (12, 120.)] {
            let shot = opened.views().initial(fit, Some(number))?;
            assert!((shot.vertical_fov() - fov).abs() < 2e-5);
        }
        assert!((opened.views().shot(12)?.aspect_ratio - 4. / 3.).abs() < 1e-5);
        let node_count = |world: &mut bevy_ecs::world::World| {
            world.query::<&crate::scene::Node>().iter(world).count()
        };
        let before = node_count(&mut opened.world);
        api.attach_camera(&mut opened.world, got);
        let next = dir.path().join(format!("第二次.{ext}"));
        Export::capture(&mut opened.world, contents.clone(), true)?.save(&next)?;
        let mut again = Usd.open(&next)?;
        assert_eq!(node_count(&mut again.world), before);
    }
    Ok(())
}
#[test]
fn shared_instances_move_independently() -> Result<()> {
    let mut doc = decode(&fixture())?;
    let snap = doc.native_snapshot().unwrap();
    let mut target = threert_render::world::World::default();
    crate::trace::populate(&mut target, &snap)?;
    target.take_changes();
    let id = *snap
        .bindings
        .objects
        .iter()
        .find(|(_, i)| **i == 1)
        .unwrap()
        .0;
    let other = target.objects[&4].matrix;
    let initial = target.objects[&5].matrix;
    let api = crate::transforms::Transforms;
    api.begin(&mut doc.world, id)?;
    let mut changed = api.translate_to(&mut doc.world, glam::Vec3::new(3., 2., 1.))?;
    api.commit(&mut doc.world)?;
    changed.push(id);
    let staged = snap.bindings.stage(&doc.world, &changed, &mut target)?;
    assert_eq!(staged.updated, 1);
    assert!(!staged.light_moved);
    assert_ne!(target.objects[&5].matrix, initial);
    assert_eq!(target.objects[&4].matrix, other);
    let repeated = snap.bindings.stage(&doc.world, &changed, &mut target)?;
    assert_eq!(repeated.updated, 0);
    assert!(!repeated.light_moved);
    assert!(
        snap.bindings
            .stage(&decode(&fixture())?.world, &changed, &mut target)
            .is_err()
    );
    let ids = api.undo(&mut doc.world)?;
    snap.bindings.stage(&doc.world, &ids, &mut target)?;
    assert_eq!(target.objects[&5].matrix, initial);
    Ok(())
}
#[test]
fn shared_mesh_survives_extraction() {
    let mut doc = decode(&fixture()).unwrap();
    let snap = doc.native_snapshot().unwrap();
    let a = &snap.instances;
    assert_eq!(a.len(), 2);
    assert!(Arc::ptr_eq(&a[0].0.0, &a[1].0.0));
    assert_eq!(doc.extract().unwrap().triangles, 2);
    assert!(doc.render_asset.is_none());
}
#[test]
fn malformed_stream_rejected() {
    let mut data = fixture();
    assert!(decode(&data[..data.len() - 1]).is_err());
    *data.last_mut().unwrap() = 1;
    assert!(decode(&data).is_err());
    assert!(decode(b"glTF0000").is_err());
}
