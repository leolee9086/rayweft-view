//! 连续移动自发光灯板。读出的是接收墙上的线性红通道，不是灯板本身或显示映射后的截图。

use super::{WALL_X, lamp_regions, lamp_scene, region_red};
use anyhow::{Context, Result, ensure};

// 对每个像素先算帧差再求均方根，避免亮暗噪声在区域平均时相消。
// 用该段平均亮度归一化，稳定的空间渐变不会被误记成闪烁。
fn pixel_change(frames: &[[f32; 400]], level: f32) -> f32 {
    let squares = frames
        .windows(2)
        .map(|pair| {
            pair[0]
                .iter()
                .zip(&pair[1])
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>()
        })
        .sum::<f32>();
    (squares / ((frames.len() - 1) * 400) as f32).sqrt() / level
}

// 绝对时间驱动真实的 Cordis 插件；比较同一位置的去程、回程与停稳后的墙面。
// 每帧在提交后同步读回，因此分开报告主机更新和渲染含读回耗时。
#[test]
#[ignore = "需要硬件光追"]
fn animated_emission_receiver() -> Result<()> {
    use crate::{
        animation::Oscillation,
        transforms::{
            TransformPlugin, Transforms,
            modifiers::{Modifiers, Transport},
        },
    };
    use std::time::Instant;
    let (mut doc, _native, _camera, mut trace) = lamp_scene()?;
    // 同一轨迹切至直出，可区分光照采样滞后与重建历史滞后。这不是摄影出图路径。
    let raw = std::env::var_os("RAYWEFT_MOTION_RAW").is_some();
    if raw {
        trace
            .core
            .set_reconstruction(threert_render::live::Method::Off);
    }
    let w = &mut doc.world;
    let panel = trace
        .transform_page(w, 0)?
        .into_iter()
        .find(|v| v.name.as_deref() == Some("panel"))
        .context("找不到灯板")?;
    let id = Transforms.resolve(w, &panel.entity)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = cordis::Context::new();
    let _provider = rt
        .block_on(ctx.spawn(cordis::PreparedPlugin::from_input(TransformPlugin, ())))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _osc = rt
        .block_on(ctx.spawn(cordis::PreparedPlugin::from_input(Oscillation, ())))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let api = ctx.try_service::<Modifiers>()?;
    let mut layer = api
        .specs()
        .into_iter()
        .find(|s| s.key == "oscillation")
        .context("往返动画插件未注册")?
        .defaults();
    layer.values = vec![-1., 0., 0., 4.];
    api.configure(w, id, layer)?;
    let mut update_us = Vec::new();
    let mut frame_us = Vec::new();
    // 可选的分层读回多做一次 GPU 等待，不参与计时对比。
    let layers = std::env::var_os("RAYWEFT_MOTION_LAYERS").is_some();
    ensure!(
        !(raw && layers),
        "直出和分层读回是两种不同的对照，请分别运行"
    );
    let mut composed = Vec::new();
    let mut pixels = Vec::new();
    // 点击播放或拖时间轴都走同一条路径。每秒取 24 帧，沿负 X 走半个周期。
    let mean = |values: &[f32]| values.iter().sum::<f32>() / values.len() as f32;
    let mut sample = |op: Option<Transport>| -> Result<f32> {
        let start = Instant::now();
        if let Some(op) = op {
            let status = api.transport(w, op, |source, ids| {
                assert_eq!(ids, &[id]);
                trace.sync_transforms(source, ids)
            })?;
            assert_eq!(status, (1, false));
            update_us.push(start.elapsed().as_micros());
            let x = w
                .get::<crate::scene::Node>(id)
                .context("动画灯板丢失")?
                .global
                .w_axis
                .x;
            let expected = match op {
                Transport::Seek { seconds } => {
                    -(seconds * std::f64::consts::FRAC_PI_2).sin() as f32
                }
                Transport::Stop => 0.,
                _ => unreachable!(),
            };
            assert!((x - expected).abs() < 1e-5, "期望 {expected} m，实测 {x} m");
        }
        let draw = Instant::now();
        trace.core.render(1, |_, _| {});
        let hdr = trace.core.read_hdr()?;
        if op.is_some() {
            frame_us.push(draw.elapsed().as_micros());
        }
        let red = region_red(&hdr, WALL_X);
        let wall = mean(&red);
        pixels.push(red);
        if layers && op.is_some() {
            // 合成后、最终时域缩放之前；接收墙区域不含相机直见灯板。
            let [diffuse, specular, emission] = trace.core.read_signals()?;
            let d = lamp_regions(&diffuse)[1];
            let s = lamp_regions(&specular)[1];
            assert!(lamp_regions(&emission)[1] < 1e-5);
            composed.push((d, s, d + s));
        }
        ensure!(wall.is_finite() && wall >= 0., "墙面线性读数异常: {wall}");
        Ok(wall)
    };
    let start = (0..48).map(|_| sample(None)).collect::<Result<Vec<_>>>()?;
    let near = mean(&start[32..]);
    let mut sweep = vec![near];
    for frame in 1..=48 {
        let t = frame as f64 / 24.;
        sweep.push(sample(Some(Transport::Seek { seconds: t }))?);
    }
    let mut returned = vec![sweep[48]];
    for _ in 1..24 {
        returned.push(sample(None)?);
    }
    // 从同一段轨迹跳到最远端再停止；独立报告突变，避免把平滑位移和跳变混在一起。
    let mut far = vec![sample(Some(Transport::Seek { seconds: 1. }))?];
    for _ in 1..48 {
        far.push(sample(None)?);
    }
    let mut stopped = vec![sample(Some(Transport::Stop))?];
    for _ in 1..48 {
        stopped.push(sample(None)?);
    }
    // 毫米以下的真实位移仍提交发光体，墙上辐照度几乎不变。
    // 与同机位静止尾段比较，检查降噪历史有没有因运动事件而整帧失效。
    let mut quiet = Vec::new();
    for i in 0..24 {
        let seconds = if i % 2 == 0 { 0.00025 } else { 0.0 };
        quiet.push(sample(Some(Transport::Seek { seconds }))?);
    }
    let flicker = |values: &[f32]| {
        let avg = mean(values);
        (values.iter().map(|x| (x - avg).powi(2)).sum::<f32>() / values.len() as f32).sqrt() / avg
    };
    // 末两段各取 24 帧；不把运动与静止交界那一对计入任一段。
    let (before, tiny) = pixels.split_at(pixels.len() - quiet.len());
    let still = &before[before.len() - quiet.len()..];
    let held = &stopped[stopped.len() - quiet.len()..];
    let quiet_rms = pixel_change(tiny, mean(&quiet));
    let still_rms = pixel_change(still, mean(held));
    println!(
        "quiet mean={:.6} wall_cv={:.5} still_cv={:.5} pixel_rms={quiet_rms:.5} still_rms={still_rms:.5}",
        mean(&quiet),
        flicker(&quiet),
        flicker(held)
    );
    if layers {
        let gap = (1..24)
            .map(|i| (composed[i - 1].2 - composed[47 - i].2).abs())
            .sum::<f32>()
            / 23.;
        println!(
            "before_upscale mae={gap:.6} [diffuse,specular,total] @6,12,24,36,42,48,jump,stop={:?}",
            [5, 11, 23, 35, 41, 47, 48, 49].map(|i| composed[i])
        );
    }
    let curve = |v: &[f32]| [v[0], v[1], v[3], v[7], v[15], mean(&v[v.len() - 8..])];
    let far_mean = mean(&far[32..]);
    let stopped_mean = mean(&stopped[32..]);
    let signed = (1..24)
        .map(|i| sweep[i] - sweep[48 - i])
        .collect::<Vec<_>>();
    let gaps = signed.iter().map(|v| v.abs()).collect::<Vec<_>>();
    println!(
        "wall near={near:.6} sweep@0,6,..48={:?} paired_mae={:.6}",
        sweep.iter().step_by(6).collect::<Vec<_>>(),
        mean(&gaps)
    );
    println!(
        "wall paired_delta={:.6} relative_to_span={:.4} far={far_mean:.6} stopped={stopped_mean:.6}",
        mean(&signed),
        mean(&gaps) / (near - far_mean)
    );
    println!(
        "wall@1/2/4/8/16/tail8 return={:?} jump={:?} stop={:?}",
        curve(&returned),
        curve(&far),
        curve(&stopped)
    );
    // 只统计平滑轨迹，排除预热、停稳和最后两次跳变；非异步吞吐量。
    let stats = |v: &mut [u128]| {
        v.sort_unstable();
        [
            v[v.len().div_ceil(2) - 1],
            v[(v.len() * 95).div_ceil(100) - 1],
        ]
    };
    println!(
        "animated_emission n={} p50/p95 us update={:?} render_read={:?}",
        48,
        stats(&mut update_us[..48]),
        stats(&mut frame_us[..48])
    );
    assert!(far_mean > 0. && far_mean < near * 0.5);
    assert!((stopped_mean / near - 1.).abs() < 0.08);
    assert!((mean(&returned[16..]) / near - 1.).abs() < 0.08);
    assert!((sweep[24] - far_mean).abs() < (near - far_mean) * 0.25);
    assert!(sweep[48] > sweep[24]);
    // 方向正确而响应慢仍算回归。门槛相对稳态跨度，不绑定显卡的绝对亮度。
    let span = near - far_mean;
    assert!(mean(&gaps) / span < 0.18, "同位置往返差过大");
    for (op, observed, expected) in [
        ("跳远", far[0], far_mean),
        ("停止回近", stopped[0], near),
        ("平滑回近", returned[0], near),
    ] {
        assert!(
            (observed - expected).abs() < span * 0.25,
            "{op}首帧: {observed}，稳态: {expected}"
        );
    }
    assert!((mean(&quiet) / stopped_mean - 1.).abs() < 0.04);
    if !raw {
        // 微位移不应使整片墙放弃累积。约束绝对帧差，也限制相对静止段的额外波动。
        assert!(
            quiet_rms < 0.006 && quiet_rms < still_rms + 0.003,
            "微移像素波动 {quiet_rms}，静止 {still_rms}"
        );
        assert!(flicker(&quiet) < 0.01, "墙面整体亮度闪烁");
    }
    Ok(())
}
