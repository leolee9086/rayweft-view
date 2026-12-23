//! 同一视线先遇到大前板，再遇到小后板。背景、单层、双层三处取样可以区分遮挡与穿透。
use super::{Photography, Settings};
use crate::render_session::{DisplayState, FrozenView, RenderSession, Request};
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
use std::path::Path;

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
#[ignore = "需要硬件光追"]
fn camera_clips_batch_publishes_back_plate_without_old_history() -> Result<()> {
    let (mut doc, base, behind) = setup()?;
    let dir = tempfile::tempdir()?;
    let size = [192, 192];
    let native = doc.native_snapshot().context("缺少原生实例")?;
    let mut trace = Trace::open_asset(
        device::open(Workload::Trace, None, |_| {})?,
        Path::new(FIXTURE),
        base,
        size,
        Some(&native),
    )?;
    rayweft_view::materials::bind_imported(&mut doc.world, &mut trace)?;
    let mut session = RenderSession::default();
    let current = FrozenView::current(&doc.world, base);
    current.sync(&mut trace)?;
    let preview = Request::interactive(session.plan(&trace.core, current, size, None)?);
    session.advance(&mut trace.core, &preview, 0, DisplayState::Ready, None)?;
    let settings = Settings {
        frames: 8,
        exr: true,
        ..Default::default()
    };
    let mut shot = Photography.batch(
        &session,
        size,
        settings,
        dir.path().into(),
        FrozenView::batch(&mut doc, base)?,
    )?;
    // 排队后把深度框挪到前板前方。泄漏当前 ECS 快照就会错误地保留大板。
    Transforms.world_batch(
        &mut doc.world,
        &[behind],
        Mat4::from_translation(Vec3::Z),
        |_, _| Ok(()),
    )?;
    for (i, expected) in [0b11110, 0b01100, 0b00110, 0b00100].into_iter().enumerate() {
        assert_eq!(shot.sequence(), (i + 1, 4));
        while !shot.finished() {
            let view = &shot.request.plan.view;
            trace.update(view.camera, size)?;
            view.sync(&mut trace)?;
            shot.done = session
                .advance(
                    &mut trace.core,
                    &shot.request,
                    shot.done,
                    DisplayState::Ready,
                    None,
                )?
                .unwrap();
            let frame = session.latest()?;
            assert_eq!(frame.stamp.accumulated, shot.done);
            if shot.done == 1 {
                assert_eq!(frame.metadata()["history_change"], "clips");
            }
        }
        let result = session.finish(&mut trace.core, shot.request.id)?;
        let path = dir.path().join(format!("成片-{i}.exr"));
        result.save_linear(&path)?;
        let image = image::open(path)?.to_rgb32f();
        // 眼距四米，前板半宽约 77 像素，后板约 26 像素。采样点避开抗锯齿边界。
        let values = [44, 84, 108, 148, 184].map(|x| image.get_pixel(x, 96).0[0]);
        let mask = values
            .into_iter()
            .fold(0, |mask, r| mask * 2 + i32::from(r > 0.3));
        println!("机位 {}：线性红 {values:?}，掩码 {mask:05b}", i + 1);
        assert_eq!(mask, expected);
        assert_eq!(shot.advance(), i != 3);
    }
    Ok(())
}
