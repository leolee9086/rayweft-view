//! 黑天里唯一的光源是斜灯板。只裁相机首段时，接收墙不该跟着灭掉。
use super::{lamp_regions, lamp_scene};
use crate::{
    clipping::{ClipVolume, Filter, Placed, Visibility},
    materials::Bridge,
    trace::Trace,
    transforms::Transforms,
};
use anyhow::{Context, Result};
use glam::{Mat4, Vec3};
use rayweft_material_api::{Edit, MaterialService};

#[test]
#[ignore = "需要硬件光追"]
fn camera_clips_keep_emitter_and_reuse_static_binding() -> Result<()> {
    let (mut doc, _native, camera, mut trace) = lamp_scene()?;
    let world = doc.world.id();
    let panel = trace
        .transform_page(&mut doc.world, 0)?
        .into_iter()
        .find(|r| r.name.as_deref() == Some("panel"))
        .context("缺少斜灯板")?;
    let id = Transforms.resolve(&doc.world, &panel.entity)?;
    let clip = |x: f32| -> Result<Visibility> {
        let shape = ClipVolume::new([Some(0.), None, None], [None; 3])?;
        let filter = Filter {
            include: Some([id].into()),
            ..Default::default()
        };
        Ok(Visibility::new(vec![Placed::new(
            shape,
            Mat4::from_translation(Vec3::X * x),
            filter,
        )?]))
    };
    let cut = clip(0.)?;
    let shifted = clip(-2.)?;
    let measure = |trace: &mut Trace, snapshot: Option<&Visibility>| -> Result<[f32; 2]> {
        for i in 0..48 {
            trace.update(camera, [160, 160])?;
            trace.sync_camera_clips(world, snapshot)?;
            let mut reset = None;
            trace
                .core
                .render_with_inputs(1, None, |_, f| reset = Some(f.reset));
            assert_eq!(reset, Some(i == 0), "第 {i} 帧历史状态不对");
        }
        Ok(lamp_regions(&trace.core.read_hdr()?))
    };
    let full = measure(&mut trace, None)?;
    let hidden = measure(&mut trace, Some(&cut))?;
    let start = std::time::Instant::now();
    for _ in 0..100_000 {
        trace.sync_camera_clips(world, Some(std::hint::black_box(&cut)))?;
    }
    let elapsed = start.elapsed();
    // 快照重新分配但值相同，也不能刷新或打断静态累积。
    trace.sync_camera_clips(world, Some(&clip(0.)?))?;
    let mut reset = None;
    trace
        .core
        .render_with_inputs(1, None, |_, f| reset = Some(f.reset));
    assert_eq!(reset, Some(false));
    let moved = measure(&mut trace, Some(&shifted))?;
    let restored = measure(&mut trace, None)?;
    assert!(!trace.core.camera_clips_bound());
    let bridge = Bridge::default();
    bridge.start(1, &mut doc.world, &mut trace)?;
    let mut lamp = bridge.snapshot().unwrap().entries[0].recipe.clone();
    lamp.settings.intensity = 0.;
    bridge.execute(
        1,
        &mut doc.world,
        &mut trace,
        Edit::Replace(0, Box::new(lamp)),
    )?;
    let dark = measure(&mut trace, Some(&cut))?;
    println!(
        "线性红均值 [灯板, 接收墙]：原始 {full:?}，隐藏 {hidden:?}，移框 {moved:?}，清空 {restored:?}，灭灯 {dark:?}；十万次同快照同步 {elapsed:?}"
    );
    assert!(full[0] > 1. && full[1] > 1e-4);
    assert!(hidden[0].abs() < 0.01 * full[0]);
    assert!((hidden[1] / full[1] - 1.).abs() < 0.08);
    for i in 0..2 {
        assert!((moved[i] / full[i] - 1.).abs() < 0.08);
        assert!((restored[i] / full[i] - 1.).abs() < 0.08);
        assert!(dark[i].abs() < 0.01 * full[i]);
    }
    Ok(())
}
