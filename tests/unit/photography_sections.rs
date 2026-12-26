//! 带孔方管：横切面有图片，另一实体的同形面没有。侧框只收窄保留范围。
use super::*;
use rayweft_view::{
    clipping::{section::Pattern, slice::Face},
    transforms::clips,
};
use std::sync::Arc;

const MODEL: &str = "examples/section-demo.usda";
const ASPECT: f32 = 1.6;

fn fixture() -> Result<(Document, Orbit, Entity)> {
    let mut doc = Usd.open(Path::new(MODEL))?;
    let base = doc
        .views()
        .initial(Orbit::fit(-Vec3::ONE, Vec3::ONE, ASPECT), None)?;
    let owner = clips::choices(&mut doc.world)[0].0;
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(256, 256, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut png, image::ImageFormat::Png)?;
    let face = Face {
        volume: 0,
        axis: 2,
        upper: true,
    };
    doc.edit_section(
        None,
        face,
        [-3.5, 0.],
        Some(Arc::new(Pattern::image(png.get_ref(), 1.)?)),
        |_, _| Ok(()),
    )?
    .context("横剖未写入图片")?;
    let w = &mut doc.world;
    Transforms.attach_camera(w, base);
    let twin = clips::clip(w, owner).unwrap().clone();
    let mut mount = |clip| {
        Transforms
            .create_clip(w, "横剖", Mat4::IDENTITY, clip, |_, _| Ok(()))
            .map(|v| v.0)
    };
    let bare = mount(twin.clone())?;
    let side = mount(Clip {
        shape: ClipVolume::new([None; 3], [Some(-0.5), None, None])?,
        ..twin
    })?;
    // 一、三、五号共享非当前名单，但镜头不同。四号用另一个同形同名、未绑定图片的框。
    for (ids, fov, near) in [
        (vec![owner, side], 39., 0.1),
        (vec![owner], 39., 0.1),
        (vec![side, owner, side], 41., 0.2),
        (vec![bare, side], 39., 0.1),
        (vec![owner, side], 43., 0.3),
        (vec![], 39., 0.1),
    ] {
        let set = ClipSet::only(&doc.world, ids)?;
        Transforms.edit_camera(&mut doc.world, CameraEdit::Clips(set))?;
        let camera = base.with_vertical_fov(fov)?.with_near_clip(near)?;
        doc.views_mut().remember(camera, ASPECT)?;
    }
    Ok((doc, base, side))
}

fn shift(doc: &mut Document, side: Entity) -> Result<()> {
    Transforms.world_batch(
        &mut doc.world,
        &[side],
        Mat4::from_translation(-Vec3::X * 1.5),
        |_, _| Ok(()),
    )?;
    Ok(())
}

fn area(view: &FrozenView) -> f32 {
    assert_eq!(view.caps.0.len(), 1);
    let cap = &view.caps.0[0];
    let mesh = &cap.geometry.0[0];
    mesh.indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|tri| {
            let [a, b, c] = tri.map(|i| {
                cap.transform
                    .transform_point3(mesh.positions[i as usize].into())
            });
            let signed = (b - a).cross(c - a).z * 0.5;
            assert!(signed > 0.);
            signed
        })
        .sum()
}

fn check(views: &[FrozenView], cut: f32) {
    assert_eq!(
        views.iter().map(FrozenView::clip_count).collect::<Vec<_>>(),
        [2, 1, 2, 2, 2, 0]
    );
    for (i, fov, near) in [(0, 39., 0.1), (2, 41., 0.2), (4, 43., 0.3)] {
        assert!((views[i].camera.vertical_fov() - fov).abs() < 0.001);
        assert!((views[i].camera.near_clip() - near).abs() < 1e-5);
        assert!((area(&views[i]) - cut).abs() < 1e-5);
    }
    assert!((area(&views[1]) - 12.).abs() < 1e-5);
    assert!(views[3].caps.0.is_empty() && views[5].caps.0.is_empty());
}

#[test]
fn batch_shares_only_matching_members_not_cameras() -> Result<()> {
    let (mut doc, base, _) = fixture()?;
    let views = FrozenView::batch(&mut doc, base)?;
    check(&views, 10.);
    assert_eq!(FrozenView::current(&doc.world, base)?.clip_count(), 0);
    assert!(
        views[0].clips == views[3].clips,
        "同形异主对照必须具有相同可见范围"
    );
    let mut meshes = std::collections::HashSet::new();
    let mut tiles = std::collections::HashSet::new();
    for i in [0, 2, 4] {
        let cap = &views[i].caps.0[0];
        meshes.insert(Arc::as_ptr(&cap.geometry.0));
        tiles.insert(Arc::as_ptr(cap.generated.recipe.maps[0].as_ref().unwrap()));
    }
    assert_eq!(
        (meshes.len(), tiles.len()),
        (1, 1),
        "同批三个同名单机位应共享网格和解码图"
    );
    Ok(())
}

#[tokio::test]
async fn background_capture_outlives_world_but_not_its_owner() -> Result<(), cordis::BoxError> {
    use crate::{
        files::{FilePlugin, Files, Lane},
        photography::{PhotoViews, Preparation},
    };
    use cordis::PreparedPlugin;
    use tokio::{sync::oneshot, time::timeout};
    const WAIT: Duration = Duration::from_secs(10);
    let ctx = cordis::Context::new();
    let handle = ctx
        .spawn(PreparedPlugin::from_input(FilePlugin, ()))
        .await?;
    let files = ctx.try_service::<Files>()?;
    let (mut doc, base, side) = fixture()?;
    let batch = PhotoViews::batch(&mut doc, base)?;
    assert_eq!(batch.len(), 6);
    let mut owner = Preparation::default();
    let (ready, started) = oneshot::channel();
    let (release, hold) = mpsc::channel();
    let (done, reply) = oneshot::channel();
    owner.submit(|ticket| {
        let worker = ticket.clone();
        files.dispatch(
            Lane::Read,
            move || {
                ready.send(std::thread::current().id()).unwrap();
                hold.recv_timeout(WAIT)?;
                worker.run(batch)
            },
            move |result| {
                let _ = done.send((ticket, result));
            },
        )
    })?;
    assert_ne!(timeout(WAIT, started).await??, std::thread::current().id());
    assert!(owner.submit(|_| panic!("不应重复提交")).is_err());
    shift(&mut doc, side)?;
    recall(&mut doc, 1)?;
    let single = PhotoViews::current(&doc.world, base);
    drop(doc);
    release.send(())?;
    let (ticket, old) = timeout(WAIT, reply).await??;
    let old = old?.context("旧机位丢失")?;
    check(&old, 10.);
    // 结果已排队时撤回，晚到的成功与失败都无权接管下一次准备。
    assert!(owner.cancel());
    let (done, fresh) = oneshot::channel();
    owner.submit(|next| {
        let worker = next.clone();
        files.dispatch(
            Lane::Read,
            move || worker.run(single),
            move |result| {
                let _ = done.send((next, result));
            },
        )
    })?;
    let (next, result) = timeout(WAIT, fresh).await??;
    assert!(owner.accept(ticket.clone(), Ok(Some(old))).is_none());
    assert!(
        owner
            .accept(ticket, Err(anyhow::anyhow!("旧机位解析失败")))
            .is_none()
    );
    assert!(owner.busy());
    let views = owner
        .accept(next.clone(), result)
        .context("新任务被旧回执撤回")??;
    assert!(
        owner
            .accept(next, Err(anyhow::anyhow!("重复回执")))
            .is_none()
    );
    assert_eq!(views.len(), 1);
    assert!((area(&views[0]) - 6.).abs() < 1e-5);
    files.drain().await;
    assert!(
        owner
            .submit(|_| files.dispatch(Lane::Read, || Ok(()), |_| unreachable!()))
            .is_err()
    );
    assert!(!owner.busy());
    handle.dispose().await?;
    Ok(())
}

#[test]
fn revoked_work_stops_before_next_group_and_cannot_clear_retry() -> Result<()> {
    use crate::photography::{PhotoViews, Preparation};
    let (mut doc, base, _) = fixture()?;
    let mut owner = Preparation::default();
    let mut failed = None;
    owner.submit(|ticket| {
        failed = Some(ticket);
        Ok(())
    })?;
    let failure = owner.accept(failed.unwrap(), Err(anyhow::anyhow!("图片解码失败")));
    assert!(matches!(failure, Some(Err(e)) if e.to_string() == "图片解码失败"));
    assert!(!owner.busy());
    let mut old = None;
    owner.submit(|ticket| {
        old = Some(ticket);
        Ok(())
    })?;
    let old = old.unwrap();
    let batch = PhotoViews::batch(&mut doc, base)?;
    assert!(owner.cancel());
    let mut next = None;
    owner.submit(|ticket| {
        next = Some(ticket);
        Ok(())
    })?;
    let result = old.clone().run(batch);
    assert!(matches!(&result, Ok(None)));
    assert!(owner.accept(old, result).is_none());
    assert!(owner.busy());
    drop(owner);
    assert!(
        next.unwrap()
            .run(PhotoViews::batch(&mut doc, base)?)?
            .is_none()
    );

    // 直接在同一份求值器内撤回，不能只在整批结束时丢弃结果。
    let calls = std::cell::Cell::new(0);
    let batch = PhotoViews::batch(&mut doc, base)?;
    let result = batch.finish(&|| {
        calls.set(calls.get() + 1);
        anyhow::ensure!(calls.get() < 2, "中止准备");
        Ok(())
    });
    assert_eq!(
        result.err().context("撤回后仍生成了机位")?.to_string(),
        "中止准备"
    );
    assert_eq!(calls.get(), 2);
    Ok(())
}

#[cfg(windows)]
#[test]
fn photography_requires_the_same_document_and_scene_after_both_waits() -> Result<()> {
    use crate::files::Origin;
    let mut session = RenderSession::default();
    let document = Origin::new(Some(2), 5);
    let scene = session.scene_version();
    let accepted = |session: &RenderSession, current, loading| {
        document.current(current, loading) && session.ensure_scene(scene).is_ok()
    };
    assert!(accepted(&session, document, false));
    assert!(!accepted(&session, document, true));
    // 追加保留模型号，重开有新的模型号；两种切换都能丢弃上一代的回执。
    assert!(!accepted(&session, Origin::new(Some(2), 6), false));
    assert!(!accepted(&session, Origin::new(Some(3), 6), false));
    session.invalidate("scene");
    assert!(!accepted(&session, document, false));
    session.ensure_scene(session.scene_version())
}

#[test]
fn moved_intersection_survives_history_and_reopen_without_mutating_old_batch() -> Result<()> {
    let (mut doc, base, side) = fixture()?;
    let original = FrozenView::batch(&mut doc, base)?;
    shift(&mut doc, side)?;
    let moved = FrozenView::batch(&mut doc, base)?;
    // 框的交集变了，不能复用旧几何；图片仍是同一份。
    let image = |view: &FrozenView| view.caps.0[0].generated.recipe.maps[0].clone().unwrap();
    let source = image(&original[0]);
    assert!(Arc::ptr_eq(&source, &image(&moved[0])));
    for (redo, expected) in [(false, 10.), (true, 6.)] {
        Transforms.replay_with(&mut doc.world, redo, |_, _| Ok(()))?;
        check(&FrozenView::batch(&mut doc, base)?, expected);
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("交叉框.usdz");
    doc.export_snapshot(None)?.save(&path)?;
    let mut restored = Usd.open(&path)?;
    let reopened = FrozenView::batch(&mut restored, base)?;
    check(&reopened, 6.);
    let decoded = image(&reopened[0]);
    assert!(!Arc::ptr_eq(&source, &decoded));
    assert_eq!(source, decoded);
    check(&original, 10.);
    check(&moved, 6.);
    Ok(())
}

const SIZE: [u32; 2] = [320, 200];
// 左壁、孔、右壁内半、右壁外半、上壁待削区、上壁保留区。每个点都离边缘至少 6 像素。
const PROBES: [[f32; 2]; 6] = [
    [-3.5, 0.],
    [-2.5, 0.],
    [-0.75, 0.],
    [-0.25, 0.],
    [-1.4, 1.5],
    [-2.5, 1.5],
];
const FULL: [bool; 6] = [true, false, true, true, true, true];
const CUT: [bool; 6] = [true, false, true, false, true, true];
const MOVED: [bool; 6] = [true, false, false, false, false, true];

fn pixels(camera: Orbit, label: &str, expected: [bool; 6], at: impl Fn(u32, u32) -> [f32; 3]) {
    let sample = |[x, y]: [f32; 2]| {
        let p = camera.matrix(ASPECT).project_point3(Vec3::new(x, y, 0.));
        let u = ((1. + p.x) * 0.5 * SIZE[0] as f32) as u32;
        let v = ((1. - p.y) * 0.5 * SIZE[1] as f32) as u32;
        at(u, v)
    };
    let colors = PROBES.map(sample);
    println!("{label}: {colors:.3?}");
    // 不仅确认没有红色，还和管外空白比对，以排除残留灰面。
    let background = sample([-4.6, -1.2]);
    for (rgb, filled) in colors.iter().zip(expected) {
        if !filled {
            assert!(
                (Vec3::from(*rgb) - Vec3::from(background))
                    .abs()
                    .max_element()
                    < 0.04,
                "{label}：空区 {rgb:?} 与背景 {background:?} 不同"
            );
        }
    }
    assert!(colors.iter().flatten().all(|x| x.is_finite()));
    assert_eq!(
        colors.map(|[r, g, b]| r > 0.6 && g < 0.15 && b < 0.15),
        expected,
        "{label}"
    );
}

fn recall(doc: &mut Document, number: usize) -> Result<()> {
    let frame = doc.views().shot(number)?;
    Transforms.edit_camera(&mut doc.world, CameraEdit::Bookmark(frame))?;
    Ok(())
}

#[path = "section_alpha.rs"]
mod alpha;

// 两个测试都跨编辑复用管线、深度和封口图层。旧缓存没失效时，下一次读回就会出错。
fn raster_reader(
    gpu: &threert_render::gpu::Gpu,
) -> impl FnMut(&Document, &FrozenView, &mut rayweft_view::preview::Mesh) -> Result<image::RgbaImage>
+ use<> {
    use rayweft_view::preview::{CapLayer, Preview, readback};
    use wgpu as w;
    let (device, queue) = (gpu.device.clone(), gpu.queue.clone());
    let (d, q) = (&device, &queue);
    let format = w::TextureFormat::Rgba8UnormSrgb;
    let preview = Preview::new(&device::pipelines(gpu), q, format);
    let size = w::Extent3d {
        width: SIZE[0],
        height: SIZE[1],
        depth_or_array_layers: 1,
    };
    let target = d.create_texture(&w::TextureDescriptor {
        label: Some("剖面离屏读回"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: w::TextureDimension::D2,
        format,
        usage: w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = Preview::depth(d, size);
    let mut layer = CapLayer::default();
    move |doc, view, mesh| {
        let (d, q) = (&device, &queue);
        mesh.sync_visibility(d, q, &preview, view.clips.as_ref(), |_| {})?;
        layer.sync(&doc.world, view.clips.as_ref(), &preview, d, q)?;
        preview.update_camera(q, view.camera.matrix(ASPECT));
        let mut encoder = d.create_command_encoder(&Default::default());
        preview.draw_scene(
            &mut encoder,
            &target.create_view(&Default::default()),
            &depth,
            std::slice::from_ref(mesh),
            layer.mesh(),
        );
        readback(d, q, encoder, &target)
    }
}

#[test]
#[ignore = "需要硬件光追；无桌面窗口"]
fn section_pixels_follow_moving_clip_and_bookmarks_in_preview_and_exr() -> Result<()> {
    use rayweft_view::{materials, preview::Mesh};
    let (mut doc, base, side) = fixture()?;
    let mut camera = base;
    let gpu = device::open(Workload::Trace, None, |_| {})?;
    let d = &gpu.device.clone();
    let mut rasterize = raster_reader(&gpu);
    let mut mesh = Mesh::from_snapshot(d, &doc.extract()?)?;
    let path = Path::new(MODEL);
    let native = doc.native_snapshot().context("缺少方管")?;
    let mut trace = Trace::open_asset(gpu, path, camera, SIZE, Some(&native))?;
    materials::bind_imported(&mut doc.world, &mut trace)?;
    // 始终使用同一图层与光追核心。只换框时也要清掉旧图案，不能靠新建渲染器清历史。
    let mut verify =
        |doc: &mut Document, trace: &mut Trace, mesh: &mut Mesh, expected| -> Result<FrozenView> {
            Transforms.pull_camera(&mut doc.world, &mut camera)?;
            let view = FrozenView::current(&doc.world, camera)?;
            let raster = rasterize(doc, &view, mesh)?;
            pixels(camera, "光栅", expected, |u, v| {
                let [r, g, b, _] = raster[(u, v)].0;
                [r, g, b].map(|x| f32::from(x) / 255.)
            });
            trace.update(camera, SIZE)?;
            if view.sync(trace)? {
                materials::rebind_document(&mut doc.world, trace)?;
            }
            for _ in 0..4 {
                trace.core.render(1, |_, _| {});
            }
            let rgb = trace.core.read_hdr()?;
            pixels(camera, "光追", expected, |u, v| {
                let i = 3 * (v * SIZE[0] + u) as usize;
                [rgb[i], rgb[i + 1], rgb[i + 2]]
            });
            Ok(view)
        };
    let photos =
        |doc: &mut Document, trace: &mut Trace, path: &Path, view: FrozenView, expected| {
            let camera = view.camera;
            verify_photographs(doc, path, trace, view, SIZE, |physical, image| {
                pixels(
                    camera,
                    if physical { "实体 EXR" } else { "摄影 EXR" },
                    expected,
                    |u, v| image[(u, v)].0,
                );
            })
        };
    for (shot, expected) in [
        (2, FULL),
        (4, [false; 6]),
        (3, CUT),
        (6, [false; 6]),
        (1, CUT),
    ] {
        recall(&mut doc, shot)?;
        verify(&mut doc, &mut trace, &mut mesh, expected)?;
    }
    let original = FrozenView::batch(&mut doc, base)?;
    photos(&mut doc, &mut trace, path, original[2].clone(), CUT)?;
    shift(&mut doc, side)?;
    verify(&mut doc, &mut trace, &mut mesh, MOVED)?;
    for (redo, expected) in [(false, CUT), (true, MOVED)] {
        Transforms.replay_with(&mut doc.world, redo, |_, _| Ok(()))?;
        verify(&mut doc, &mut trace, &mut mesh, expected)?;
    }
    let dir = tempfile::tempdir()?;
    let saved = dir.path().join("移动后.usdz");
    doc.export_snapshot(None)?.save(&saved)?;
    let mut opened = Usd.open(&saved)?;
    let initial = opened
        .views()
        .initial(Orbit::fit(-Vec3::ONE, Vec3::ONE, ASPECT), None)?;
    Transforms.attach_camera(&mut opened.world, initial);
    let mut fresh = Mesh::from_snapshot(d, &opened.extract()?)?;
    let native = opened.native_snapshot().context("重开缺少方管")?;
    trace.reopen_asset(&saved, initial, SIZE, Some(&native))?;
    materials::bind_imported(&mut opened.world, &mut trace)?;
    let moved = verify(&mut opened, &mut trace, &mut fresh, MOVED)?;
    photos(&mut opened, &mut trace, &saved, moved, MOVED)
}
