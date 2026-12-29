//! 同一视线先遇到大前板，再遇到小后板。背景、单层、双层三处取样可以区分遮挡与穿透。
use super::{ActiveShot, Photography, SceneBuilder, Settings, Writer};
use crate::render_session::{
    DisplayState, FrozenView, PageProgress, Paging, RenderSession, Request, pilot_size,
};
use anyhow::{Context, Result};
use bevy_ecs::prelude::{Entity, With};
use glam::{Mat4, Vec3};
use rayweft_view::{
    archive::Usd,
    camera::{ClipSet, Orbit},
    clipping::ClipVolume,
    device::{self, Workload},
    import::ModelFormat,
    scene::{Document, Geometry, Node},
    trace::Trace,
    transforms::{CameraEdit, Transforms, clips::Clip},
};
use std::{path::Path, sync::mpsc, time::Duration};

#[path = "photography_sections.rs"]
mod sections;

const FIXTURE: &str = "tests/fixtures/clip-twins.usda";

fn setup() -> Result<(Document, Orbit, Entity)> {
    let mut doc = Usd.open(Path::new(FIXTURE))?;
    let w = &mut doc.world;
    let mut plates: Vec<_> = w
        .query_filtered::<(Entity, &Node), With<Geometry>>()
        .iter(w)
        .map(|(id, n)| (id, n.global))
        .collect();
    plates.sort_by(|a, b| a.1.w_axis.x.total_cmp(&b.1.w_axis.x));
    assert_eq!(plates.len(), 2);
    let front = Mat4::from_translation(Vec3::Z);
    let back = Mat4::from_scale(Vec3::new(0.45, 0.45, 1.));
    for ((id, old), new) in plates.into_iter().zip([front, back]) {
        Transforms.world_batch(w, &[id], new * old.inverse(), |_, _| Ok(()))?;
    }
    let camera = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::Z * 4., Vec3::ZERO)?
        .with_vertical_fov(45.)?;
    Transforms.attach_camera(w, camera);
    let mut mount = |shape| {
        Transforms
            .create_clip(
                w,
                "同名框",
                Mat4::IDENTITY,
                Clip {
                    shape,
                    enabled: true,
                    filter: Default::default(),
                },
                |_, _| Ok(()),
            )
            .map(|v| v.0)
    };
    let behind = mount(ClipVolume::new([None; 3], [None, None, Some(0.5)])?)?;
    let right = mount(ClipVolume::new([Some(0.), None, None], [None; 3])?)?;
    // 中间两张数量一样但几何不同：既不能按数量去重，也不能把框号当作物体号。
    for ids in [vec![], vec![behind], vec![right], vec![behind, right]] {
        let scope = ClipSet::only(&doc.world, ids)?;
        Transforms.edit_camera(&mut doc.world, CameraEdit::Clips(scope))?;
        doc.views_mut().remember(camera, 1.)?;
    }
    Ok((doc, camera, behind))
}

#[test]
fn camera_clips_batch_freezes_geometry_even_after_edit() -> Result<()> {
    let (mut doc, base, behind) = setup()?;
    let views = FrozenView::batch(&mut doc, base)?;
    assert_eq!(
        views.iter().map(FrozenView::clip_count).collect::<Vec<_>>(),
        [0, 1, 1, 2]
    );
    assert!(views.iter().all(|v| v.camera == views[0].camera));
    assert!(views[1] != views[2]);
    let id = doc.world.spawn_empty().id();
    Transforms.world_batch(
        &mut doc.world,
        &[behind],
        Mat4::from_translation(Vec3::Z),
        |_, _| Ok(()),
    )?;
    let updated = FrozenView::batch(&mut doc, base)?;
    assert!(views[0] == updated[0] && views[2] == updated[2]);
    assert!(!views[1].clips.as_ref().unwrap().contains(id, Vec3::Z));
    assert!(updated[1].clips.as_ref().unwrap().contains(id, Vec3::Z));
    assert!(views[3] != updated[3]);
    Ok(())
}

#[test]
fn same_clip_list_different_hidden_instances_freeze_separately() -> Result<()> {
    use rayweft_view::display::{self, Edit, Rule};
    let mut doc = Usd.open(Path::new(FIXTURE))?;
    let base = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.);
    Transforms.attach_camera(&mut doc.world, base);
    let ids = doc
        .world
        .query_filtered::<Entity, With<Geometry>>()
        .iter(&doc.world)
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 2);
    let apply = |doc: &mut Document, edit| -> Result<()> {
        display::operation(&doc.world, edit)
            .run(&Transforms, &mut doc.world, &mut |_, _| Ok((0, false)))?;
        Ok(())
    };
    // 无裁剪框，两个掩码数量也相同。切到新状态不能改写早先已保存的机位。
    apply(&mut doc, Edit::Set(vec![ids[0]], Rule::Hide))?;
    doc.views_mut().remember(base, 1.)?;
    apply(&mut doc, Edit::Duplicate("另一张".into()))?;
    apply(&mut doc, Edit::Set(vec![ids[0]], Rule::Inherit))?;
    apply(&mut doc, Edit::Set(vec![ids[1]], Rule::Hide))?;
    doc.views_mut().remember(base, 1.)?;
    let batch = super::PhotoViews::batch(&mut doc, base)?;
    apply(&mut doc, Edit::Set(vec![ids[1]], Rule::Inherit))?;
    let frozen = batch.finish(&|| Ok(()))?;
    assert_eq!(frozen.len(), 2);
    for (i, shot) in frozen.iter().enumerate() {
        let mask = shot.clips.as_ref().context("无框机位丢失显隐")?;
        assert!(mask.is_empty());
        assert!(mask.hidden(ids[i]));
        assert!(!mask.hidden(ids[1 - i]));
    }
    Ok(())
}

const WAIT: Duration = Duration::from_secs(120);

fn preview(doc: &mut Document, base: Orbit, size: [u32; 2]) -> Result<(Trace, RenderSession)> {
    let native = doc.native_snapshot().context("缺少原生实例")?;
    let mut trace = Trace::open_asset(
        device::open(Workload::Trace, None, |_| {})?,
        Path::new(FIXTURE),
        base,
        size,
        Some(&native),
    )?;
    rayweft_view::materials::bind_imported(&mut doc.world, &mut trace)?;
    // 不能只靠新核心的默认值凑巧和编辑核心一样。
    trace.core.bounces = if trace.core.bounces == 3 { 4 } else { 3 };
    let mut session = RenderSession::default();
    let current = FrozenView::current(&doc.world, base)?;
    current.sync(&mut trace)?;
    let preview = Request::interactive(session.plan(&trace.core, current, size, None)?);
    session.advance(&mut trace.core, &preview, 0, DisplayState::Ready, None)?;
    Ok((trace, session))
}

fn settings() -> Settings {
    Settings {
        frames: 8,
        exr: true,
        ..Default::default()
    }
}

fn launch(
    builder: &mut SceneBuilder,
    active: &ActiveShot,
    editor: &Trace,
) -> Result<mpsc::Receiver<super::Built>> {
    let (tx, rx) = mpsc::channel();
    assert!(active.preparing());
    assert!(active.job.request.plan.view.physical.is_none());
    assert!(!builder.prepare(active, editor, move |built| tx.send(built).unwrap())?);
    assert!(builder.busy());
    Ok(rx)
}

fn prepare(builder: &mut SceneBuilder, active: &mut ActiveShot, editor: &mut Trace) -> Result<()> {
    let rx = launch(builder, active, editor)?;
    assert!(active.split(editor).is_err());
    let stats = builder
        .accept(Some(active), rx.recv_timeout(WAIT)?)?
        .context("未接收当前机位")?;
    assert_eq!(active.job.request.plan.view.physical, Some(stats));
    assert!(!builder.busy() && !active.preparing());
    let device = editor.core.g.device.clone();
    let bounces = editor.core.bounces;
    let (_, photo) = active.split(editor)?;
    assert_eq!(photo.core.g.device, device);
    assert_eq!(photo.core.bounces, bounces);
    Ok(())
}

fn allocations(editor: &Trace, stage: &str) -> Result<()> {
    let device = &editor.core.g.device;
    device.poll(wgpu::PollType::wait_indefinitely())?;
    if let Some(report) = device.generate_allocator_report() {
        println!(
            "{stage}：设备分配器已用 {} 字节，保留 {} 字节",
            report.total_allocated_bytes, report.total_reserved_bytes
        );
    }
    Ok(())
}

fn metadata(path: &Path) -> Result<serde_json::Value> {
    use exr::block;
    let reader = block::read(std::io::BufReader::new(std::fs::File::open(path)?), true)?;
    let comments = reader.headers()[0]
        .own_attributes
        .comments
        .as_ref()
        .context("EXR 缺少成片元数据")?;
    Ok(serde_json::from_str(&comments.to_string())?)
}

#[test]
#[ignore = "需要硬件光追"]
fn camera_clips_batch_publishes_back_plate_without_old_history() -> Result<()> {
    run_batch(false)
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_clips_batch_keeps_sealed_pixels_after_core_release() -> Result<()> {
    run_batch(true)
}

#[test]
#[ignore = "需要硬件光追；同一视口连续切换曝光和独立裁剪建场"]
fn camera_exposure_batch_rebinds_optics_without_moving_the_lens() -> Result<()> {
    use rayweft_view::camera::{Exposure, ExposureMode};
    let dir = tempfile::tempdir()?;
    let (mut doc, base, _) = setup()?;
    let size = [192, 192];
    let (mut editor, mut session) = preview(&mut doc, base, size)?;
    let mut builder = SceneBuilder::default();
    for physical in [false, true] {
        let exposures = [
            Exposure {
                ev100: 2.,
                ..Default::default()
            },
            Exposure {
                mode: ExposureMode::Auto,
                compensation: 1.,
                ..Default::default()
            },
            Exposure {
                mode: ExposureMode::Physical,
                aperture: 1.,
                shutter_seconds: 0.5,
                iso: 100.,
                ..Default::default()
            },
            Exposure::default(),
        ];
        let views = exposures
            .into_iter()
            .map(|e| FrozenView::selected(&mut doc, base.with_exposure(e)?, Some(4)))
            .collect::<Result<Vec<_>>>()?;
        let mut options = settings();
        options.frames = 2;
        let paths = options.batch_paths(dir.path(), views.len());
        let rayweft_output::Selection::Ready(targets) =
            rayweft_output::Target::select(paths, |_| unreachable!())?
        else {
            anyhow::bail!("缺少机位目标")
        };
        let job = Photography.schedule(&session, size, options, views, targets)?;
        let mut active =
            ActiveShot::new(job, physical, Some(&editor), &mut doc, Path::new(FIXTURE))?;
        for (i, e) in exposures.into_iter().enumerate() {
            if physical {
                prepare(&mut builder, &mut active, &mut editor)?;
            }
            let (shot, trace) = active.split(&mut editor)?;
            while !shot.finished() {
                trace.update(shot.request.plan.capture_camera()?, size)?;
                shot.request.plan.view.sync(trace)?;
                shot.submit(&mut session, trace, DisplayState::Ready, None)?;
            }
            let info = session.finish(&mut trace.core, shot.request.id)?.metadata();
            assert_eq!(info["plan"]["camera_exposure"], serde_json::json!(e));
            let scale = info["exposure_scale"].as_f64().context("缺少曝光读回")?;
            assert_eq!(info["automatic"], e.mode == ExposureMode::Auto);
            if e.mode == ExposureMode::Auto {
                assert!(info["plan"]["metered_ev100"].is_number() && scale > 0.);
            } else {
                assert_eq!(scale, f64::from((-e.manual_ev100()).exp2()));
            }
            println!("独立世界={physical}，机位 {i}，曝光倍率 {scale}");
            assert_eq!(active.advance(), i != 3);
        }
    }
    Ok(())
}

fn run_batch(physical: bool) -> Result<()> {
    let (mut doc, base, behind) = setup()?;
    let dir = tempfile::tempdir()?;
    let size = [192, 192];
    let (mut editor, mut session) = preview(&mut doc, base, size)?;
    let frame = editor.core.frame;
    let bounces = editor.core.bounces;
    let mut builder = SceneBuilder::default();
    let (tx, rx) = mpsc::channel();
    let mut writer = Writer::new(move |receipt| tx.send(receipt).unwrap())?;
    let views = FrozenView::batch(&mut doc, base)?;
    let paths = settings().batch_paths(dir.path(), views.len());
    std::fs::write(&paths[0], b"original")?;
    std::fs::write(&paths[2], b"original")?;
    let rayweft_output::Selection::Ready(targets) =
        rayweft_output::Target::select(paths.clone(), |conflicts| {
            assert_eq!(conflicts, [&paths[0], &paths[2]]);
            Ok(rayweft_output::Decision::Replace)
        })?
    else {
        anyhow::bail!("缺少批次目标")
    };
    let job = Photography.schedule(&session, size, settings(), views, targets)?;
    let mut active = ActiveShot::new(job, physical, Some(&editor), &mut doc, Path::new(FIXTURE))?;
    // 排队后把深度框挪到前板前方。泄漏当前 ECS 快照就会错误地保留大板。
    Transforms.world_batch(
        &mut doc.world,
        &[behind],
        Mat4::from_translation(Vec3::Z),
        |_, _| Ok(()),
    )?;
    allocations(&editor, "编辑预览")?;
    for (i, expected) in [0b11110, 0b01100, 0b00110, 0b00100].into_iter().enumerate() {
        if physical {
            prepare(&mut builder, &mut active, &mut editor)?;
            allocations(&editor, "编辑与摄影")?;
            let stats = active.job.request.plan.view.physical.unwrap();
            assert_eq!(stats.removed_instances, [0, 1, 0, 1][i]);
            assert_eq!(stats.changed_instances, [0, 0, 2, 1][i]);
        } else {
            assert!(!active.preparing());
        }
        let (shot, trace) = active.split(&mut editor)?;
        assert_eq!(shot.sequence(), (i + 1, 4));
        while !shot.finished() {
            let view = &shot.request.plan.view;
            trace.update(view.camera, size)?;
            view.sync(trace)?;
            assert!(
                shot.submit(&mut session, trace, DisplayState::Ready, None)?
                    .is_some()
            );
            let frame = session.latest()?;
            assert_eq!(frame.stamp.accumulated, shot.done);
            if shot.done == 1 {
                assert_eq!(frame.metadata()["history_change"], "clips");
            }
        }
        let result = session.finish(&mut trace.core, shot.request.id)?;
        let stamp = result.stamp;
        let path = shot.target.path().to_owned();
        let (gate, wait) = mpsc::channel();
        writer.photo(1, shot, result, Some(wait))?;
        // 验证封版持有自己的像素，不能靠摄影核心活到文件写完。
        assert_eq!(active.advance(), i != 3);
        if physical {
            assert!(active.split(&mut editor).is_err());
            assert_eq!(editor.core.frame, frame);
        }
        if i == 0 || i == 2 {
            assert_eq!(std::fs::read(&path)?, b"original");
        }
        gate.send(())?;
        let receipt = rx.recv_timeout(WAIT)?;
        if i == 0 {
            writer.reset_document();
        }
        assert_eq!(
            writer.acknowledge(&receipt),
            i != 0,
            "旧回执仍归还配额，但不得报告到追加后的场景"
        );
        assert!(!receipt.failed, "{}", receipt.message);
        assert_eq!(receipt.stamp, stamp);
        let meta = metadata(&path)?;
        assert_eq!(meta["stamp"], serde_json::to_value(stamp)?);
        assert_eq!(meta["plan"]["profile"]["bounces"], bounces);
        assert_eq!(meta["plan"]["camera_clip_count"], [0, 1, 1, 2][i]);
        assert_eq!(meta["plan"]["physical_clips"], physical);
        assert_eq!(
            meta["plan"]["physical_slice"],
            result.metadata()["plan"]["physical_slice"]
        );
        let image = image::open(path)?.to_rgb32f();
        // 眼距四米，前板半宽约 77 像素，后板约 26 像素。采样点避开抗锯齿边界。
        let values = [44, 84, 108, 148, 184].map(|x| image.get_pixel(x, 96).0[0]);
        let mask = values
            .into_iter()
            .fold(0, |mask, r| mask * 2 + i32::from(r > 0.3));
        println!("机位 {}：线性红 {values:?}，掩码 {mask:05b}", i + 1);
        assert_eq!(mask, expected);
        if physical {
            allocations(&editor, "释放摄影核心并落盘")?;
        }
    }
    assert!(!writer.busy());
    Ok(())
}

// 六帧末段每侧有 176 像素真实邻域，半幅还需容纳相位补齐和至少一步位移。
// 保持 16:9 且取 384 像素核心，让两段都确实有两个不同原点。
const FILM: [u32; 2] = [768, 432];
const MID: u32 = FILM[0] / 2;

fn single(
    doc: &mut Document,
    base: Orbit,
    session: &RenderSession,
    editor: &Trace,
    dir: &Path,
    paged: bool,
) -> Result<ActiveShot> {
    let view = FrozenView::selected(doc, base, Some(4))?;
    let path = dir.join(if paged { "逆序.exr" } else { "整幅.exr" });
    let mut job = Photography.start(session, view, FILM, settings(), path)?;
    if paged {
        let mode = Paging::select(FILM, Some(MID), true, job.settings.frames, false);
        job.request = Request::new(job.request.plan.clone(), mode, dir);
    }
    ActiveShot::new(job, true, Some(editor), doc, Path::new(FIXTURE))
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_clips_discard_stale_build_and_cancel_pilot_without_losing_preview() -> Result<()> {
    let (mut doc, base, _) = setup()?;
    let dir = tempfile::tempdir()?;
    let (mut editor, mut session) = preview(&mut doc, base, FILM)?;
    let frame = editor.core.frame;
    let saved = session.latest()?.stamp;
    let mut builder = SceneBuilder::default();
    let mut old = single(&mut doc, base, &session, &editor, dir.path(), false)?;
    let stale = launch(&mut builder, &old, &editor)?;
    old.cancel(&builder, &mut session, Some(&mut editor));
    let mut active = single(&mut doc, base, &session, &editor, dir.path(), true)?;
    assert_ne!(old.job.request.id, active.job.request.id);
    drop(old);
    // 直到收到旧回执，新建场都不能抢跑。即便旧线程已经成功，结果也必须丢弃。
    assert!(!builder.prepare(&active, &editor, |_| panic!("不应同时建造两个场景"))?);
    assert!(
        builder
            .accept(Some(&mut active), stale.recv_timeout(WAIT)?)?
            .is_none()
    );
    assert!(active.preparing() && !builder.busy());
    assert_eq!(saved, session.latest()?.stamp);
    prepare(&mut builder, &mut active, &mut editor)?;
    let (job, photo) = active.split(&mut editor)?;
    job.request.plan.view.sync(photo)?;
    assert!(session.warming(&job.request));
    assert!(
        job.submit(&mut session, photo, DisplayState::Ready, None)?
            .is_none()
    );
    assert_eq!(session.page_progress(), Some(PageProgress::Training(1)));
    assert_eq!(job.done, 0);
    active.cancel(&builder, &mut session, Some(&mut editor));
    assert!(!session.paging() && !active.job.target.path().try_exists()?);
    assert_eq!(saved, session.latest()?.stamp);
    drop(active);

    // 异文档相机不能复用碰巧相同的 Bevy 实体号，也不能静默降级成只裁画面。
    let (other, camera, _) = setup()?;
    let mut bad = single(&mut doc, base, &session, &editor, dir.path(), false)?;
    bad.job.request.plan.view = FrozenView::current(&other.world, camera)?;
    let error = launch(&mut builder, &bad, &editor)?.recv_timeout(WAIT)?;
    let err = builder.accept(Some(&mut bad), error).unwrap_err();
    assert!(err.to_string().contains("不同文档"), "{err:#}");
    assert!(bad.split(&mut editor).is_err() && !builder.busy());
    bad.cancel(&builder, &mut session, Some(&mut editor));
    assert_eq!(saved, session.latest()?.stamp);
    let original = dir.path().join("仍可用.exr");
    session.latest()?.save_linear(&original)?;
    assert_eq!(metadata(&original)?["stamp"], serde_json::to_value(saved)?);
    assert_eq!(editor.core.frame, frame);

    // 发布过当前任务的积分帧后再取消，应撤下中间版本，不能把它误作完整成片。
    let mut real = single(&mut doc, base, &session, &editor, dir.path(), false)?;
    prepare(&mut builder, &mut real, &mut editor)?;
    let (job, photo) = real.split(&mut editor)?;
    job.request.plan.view.sync(photo)?;
    assert_eq!(
        job.submit(&mut session, photo, DisplayState::Ready, None)?,
        Some(1)
    );
    assert_eq!(session.latest()?.stamp.task, job.request.id);
    real.cancel(&builder, &mut session, Some(&mut editor));
    assert!(session.latest().is_err() && !real.job.target.path().try_exists()?);
    assert_eq!(editor.core.frame, frame);
    Ok(())
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_clips_reverse_pages_match_film_and_return_to_editor() -> Result<()> {
    let (mut doc, base, _) = setup()?;
    let dir = tempfile::tempdir()?;
    let (mut editor, mut session) = preview(&mut doc, base, FILM)?;
    let frame = editor.core.frame;
    let mut builder = SceneBuilder::default();
    let mut images = Vec::new();
    for paged in [false, true] {
        let mut active = single(&mut doc, base, &session, &editor, dir.path(), paged)?;
        prepare(&mut builder, &mut active, &mut editor)?;
        let (job, photo) = active.split(&mut editor)?;
        let mut published = Vec::new();
        let mut ticks = 0;
        while !job.finished() {
            ticks += 1;
            assert!(ticks <= 64, "两个工作窗未在预期内结束");
            let view = &job.request.plan.view;
            if !session.paging() {
                photo.update(view.camera, if paged { pilot_size(FILM) } else { FILM })?;
            }
            view.sync(photo)?;
            let prev = session.latest()?.stamp;
            if let Some(n) = job.submit(&mut session, photo, DisplayState::Ready, None)? {
                let stamp = session.latest()?.stamp;
                assert_eq!((stamp.task, stamp.accumulated), (job.request.id, n));
                published.push(n);
            } else {
                assert_eq!(session.latest()?.stamp, prev);
            }
        }
        let result = session.finish(&mut photo.core, job.request.id)?;
        let path = job.target.path().to_owned();
        assert!(!active.advance());
        result.save_linear(&path)?;
        let meta = metadata(&path)?;
        if paged {
            // 固定预算只额外发布早期机位确认，后 6 帧在同一段内完成。
            assert_eq!(published, [2, 8]);
            assert_eq!(meta["paging"]["first_frame"], 2);
            assert_eq!(meta["paging"]["frames"], 6);
            assert_eq!(meta["paging"]["grid"], serde_json::json!([2, 1]));
            assert_eq!(meta["paging"]["reverse"], true);
            assert_eq!(meta["paging"]["pilot_frames"], 32);
        } else {
            assert_eq!(published, [1, 2, 3, 4, 5, 6, 7, 8]);
            assert!(meta["paging"].is_null());
        }
        assert_eq!(meta["plan"]["physical_clips"], true);
        assert_eq!(meta["plan"]["camera_clip_count"], 2);
        assert_eq!(editor.core.frame, frame);
        assert!(!session.paging());
        let image = image::open(path)?.to_rgb32f();
        assert_eq!(image.dimensions(), FILM.into());
        let cy = FILM[1] / 2;
        assert!(
            image.get_pixel(MID - 24, cy).0[0] < 0.1 && image.get_pixel(MID + 24, cy).0[0] > 0.3
        );
        images.push(image);
    }
    let mut sum = 0.;
    let mut seam = 0.;
    let mut peak = 0.0_f32;
    for (x, y, a) in images[0].enumerate_pixels() {
        let b = images[1].get_pixel(x, y);
        for (alpha, beta) in a.0.into_iter().zip(b.0) {
            let d = (alpha - beta).abs();
            assert!(d.is_finite());
            sum += f64::from(d);
            peak = peak.max(d);
            if (MID - 4..MID + 4).contains(&x) {
                seam += f64::from(d);
            }
        }
    }
    let mean = sum / f64::from(FILM[0] * FILM[1] * 3);
    let edge = seam / f64::from(8 * FILM[1] * 3);
    println!("整幅与逆序双窗：RGB 平均绝对差 {mean}，交界 8 列 {edge}，最大 {peak}");
    assert!(mean < 0.001 && edge < 0.005);
    let current = FrozenView::current(&doc.world, base)?;
    current.sync(&mut editor)?;
    let preview = Request::interactive(session.plan(&editor.core, current, FILM, None)?);
    session.advance(&mut editor.core, &preview, 0, DisplayState::Ready, None)?;
    let result = session.latest()?;
    assert_eq!((result.stamp.task, result.stamp.accumulated), (0, 1));
    assert_eq!(result.metadata()["plan"]["physical_clips"], false);
    assert_eq!(result.metadata()["history_change"], "clips");
    Ok(())
}

/// 先导与成片走摄影路径，分别重读普通和实体裁剪保存的线性文件。
fn verify_photographs(
    doc: &mut Document,
    path: &Path,
    trace: &mut Trace,
    frozen: FrozenView,
    size: [u32; 2],
    verify: impl Fn(bool, &image::Rgb32FImage),
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut session = RenderSession::default();
    let preview = Request::interactive(session.plan(&trace.core, frozen.clone(), size, None)?);
    session.advance(&mut trace.core, &preview, 0, DisplayState::Ready, None)?;
    for physical in [false, true] {
        let output = dir.path().join(format!("成片{physical}.exr"));
        let job = Photography.start(&session, frozen.clone(), size, settings(), output.clone())?;
        let mut active = ActiveShot::new(job, physical, Some(trace), doc, path)?;
        if physical {
            prepare(&mut SceneBuilder::default(), &mut active, trace)?;
        }
        let (job, editor) = active.split(trace)?;
        while !job.finished() {
            let view = &job.request.plan.view;
            editor.update(view.camera, size)?;
            view.sync(editor)?;
            job.submit(&mut session, editor, DisplayState::Ready, None)?;
        }
        let result = session.finish(&mut editor.core, job.request.id)?;
        assert_eq!(
            result.metadata()["plan"]["section_caps"],
            frozen.caps.0.len()
        );
        result.save_linear(&output)?;
        verify(physical, &image::open(output)?.to_rgb32f());
    }
    Ok(())
}

/// 使用生产版材质命令和光追核心，判定封口自身发光的线性通道，避开后墙和孔缘。
#[test]
#[ignore = "需要硬件光追；无桌面窗口"]
fn section_material_live_edit_and_history_reach_camera_rays() -> Result<()> {
    use rayweft_material_api::{Edit, Recipe};
    use rayweft_view::{
        clipping::slice::Face,
        materials::{self, Bridge},
    };
    let path = Path::new("examples/section-demo.usda");
    let mut doc = Usd.open(path)?;
    let camera = doc
        .views()
        .initial(Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.6), None)?;
    let size = [320, 200];
    let native = doc.native_snapshot().context("缺少封口测试场景")?;
    let mut trace = Trace::open_asset(
        device::open(Workload::Trace, None, |_| {})?,
        path,
        camera,
        size,
        Some(&native),
    )?;
    let bridge = Bridge::default();
    bridge.start(1, &mut doc.world, &mut trace)?;
    let face = Face {
        volume: 0,
        axis: 2,
        upper: true,
    };
    doc.paint_section_face(None, face, doc.material_slot(0)?, |_, _| Ok(()))?;
    let mut r = Recipe::default();
    r.settings.base = [0., 0., 0., 1.];
    r.settings.emission = [1., 0., 0.];
    r.settings.intensity = 4.;
    let pending = materials::FileIntent::new(&doc.world, 0)?;
    pending.submit(&mut doc.world, || Ok(()))?;
    // 旧解码在途时打开选择框；取消、拒收都不应让它丢掉行所有权。
    let cancelled = materials::FileIntent::new(&doc.world, 0)?;
    drop(cancelled);
    assert!(pending.current(&doc.world));
    let refused = materials::FileIntent::new(&doc.world, 0)?;
    let refused = refused.submit(&mut doc.world, || anyhow::bail!("读队列已满"));
    assert_eq!(refused.unwrap_err().to_string(), "读队列已满");
    assert!(pending.current(&doc.world));
    let waiting = materials::FileIntent::new(&doc.world, 0)?;
    bridge.execute(1, &mut doc.world, &mut trace, Edit::ResetAll)?;
    assert!(!pending.current(&doc.world));
    assert!(
        waiting
            .submit(&mut doc.world, || panic!("重置前的选择器不得启动解码"))
            .is_err()
    );
    let mut frozen = None;
    for (cmd, channel) in [
        (Edit::Replace(0, Box::new(r)), 0),
        (Edit::Emission(0, [0., 1., 0.], 4.), 1),
        (Edit::Undo, 0),
        (Edit::Redo, 1),
    ] {
        let stale = materials::FileIntent::new(&doc.world, 0)?;
        stale.submit(&mut doc.world, || Ok(()))?;
        let last = materials::FileIntent::new(&doc.world, 0)?;
        assert!(stale.current(&doc.world), "未获准的读取不应夺权");
        assert!(!last.current(&doc.world));
        last.submit(&mut doc.world, || Ok(()))?;
        assert!(!stale.current(&doc.world));
        assert!(last.current(&doc.world));
        let picker = materials::FileIntent::new(&doc.world, 0)?;
        bridge.execute(1, &mut doc.world, &mut trace, cmd)?;
        assert!(
            picker
                .submit(&mut doc.world, || panic!("编辑后不得受理旧选择"))
                .is_err()
        );
        assert!(
            !last.current(&doc.world),
            "手改、撤销或重做后不得接收迟到的文件"
        );
        let view = FrozenView::selected(&mut doc, camera, None)?;
        assert_eq!(view.caps.0.len(), 3);
        let first = frozen.is_none();
        frozen.get_or_insert_with(|| view.clone());
        if view.sync(&mut trace)? {
            assert!(first, "同一份三角形只改颜色不应重建场景");
            materials::rebind_document(&mut doc.world, &mut trace)?;
        }
        assert!(!view.sync(&mut trace)?);
        assert_eq!(doc.material_names()?.len(), 1);
        for _ in 0..4 {
            trace.core.render(1, |_, _| {});
        }
        let rgb = trace.core.read_hdr()?;
        let mut sum = [0.; 3];
        for y in 94..106 {
            for x in 54..66 {
                for k in 0..3 {
                    sum[k] += rgb[3 * (y * 320 + x) + k] / 144.;
                }
            }
        }
        println!("截面线性均色 {sum:?}");
        assert!(
            sum[channel] > 3.5 && sum[1 - channel] < 0.1,
            "截面换色未到达成片：{sum:?}"
        );
    }
    let red = frozen.unwrap();
    assert_eq!(
        red.caps.0[0].generated.recipe.settings.emission,
        [1., 0., 0.]
    );
    let green = FrozenView::current(&doc.world, camera)?;
    assert_eq!(green.caps.0.len(), 3);
    verify_photographs(
        &mut doc,
        path,
        &mut trace,
        green,
        size,
        |physical, image| {
            let color = image.get_pixel(60, 100).0;
            println!("摄影实体={physical} 壁厚中心 {color:?}");
            assert!(color[1] > 3.5 && color[0] < 0.3);
        },
    )?;
    // 逐项改变物理通道，在壁厚正中测线性出射辐亮度，对照同一几何与灯光。
    let mut material = Recipe::default();
    material.settings.base = [0.85, 0.22, 0.07, 1.];
    let mut metal = material.clone();
    metal.settings.metal = 1.;
    let mut smooth = metal.clone();
    smooth.settings.rough = 0.04;
    let mut normal = material.clone();
    normal.maps[1] = Some(std::sync::Arc::new(image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([128, 241, 186, 255]),
    )));
    let mut glass = material.clone();
    glass.settings.thin = true;
    glass.settings.transmission = 1.;
    glass.settings.rough = 0.04;
    let mut colors = vec![];
    for (name, recipe) in [
        ("基准", material),
        ("金属", metal),
        ("低粗糙金属", smooth),
        ("法线图", normal),
        ("薄透射", glass),
    ] {
        bridge.execute(
            1,
            &mut doc.world,
            &mut trace,
            Edit::Replace(0, Box::new(recipe)),
        )?;
        let view = FrozenView::current(&doc.world, camera)?;
        assert!(!view.sync(&mut trace)?, "只改着色时不应重建场景");
        for _ in 0..16 {
            trace.core.render(1, |_, _| {});
        }
        let rgb = trace.core.read_hdr()?;
        let mut mean = Vec3::ZERO;
        for y in 85..115 {
            for x in 54..66 {
                let offset = 3 * (y * 320 + x);
                mean += Vec3::from_slice(&rgb[offset..offset + 3]) / 360.;
            }
        }
        println!("物理响应 {name} {mean:?}");
        assert!(mean.is_finite());
        colors.push(mean);
    }
    for (a, b) in [(0, 1), (1, 2), (0, 3), (0, 4)] {
        assert!(
            colors[a].distance(colors[b]) > 0.005,
            "物理响应过近：{a} 与 {b}"
        );
    }
    for (redo, count) in [(false, 0), (true, 3)] {
        Transforms.replay_with(&mut doc.world, redo, |_, _| Ok(()))?;
        let view = FrozenView::selected(&mut doc, camera, None)?;
        assert_eq!(view.caps.0.len(), count);
        if view.sync(&mut trace)? {
            materials::rebind_document(&mut doc.world, &mut trace)?;
        }
        trace.core.render(1, |_, _| {});
    }
    Ok(())
}
