use super::publish_light;
use anyhow::Result;
use bevy_ecs::world::World;

#[test]
fn shot_progress_coalesces_until_the_slice_deadline() {
    use super::{PageProgress, shot_refresh_due};
    use std::time::{Duration, Instant};

    let start = Instant::now();
    let page = |done| {
        Some(PageProgress::Rendering {
            from: 1,
            to: 4,
            done,
            total: 16,
        })
    };
    let training = Some(PageProgress::Training(32));
    let due = |ms, previous, current| {
        shot_refresh_due(
            Some(start),
            start + Duration::from_millis(ms),
            previous,
            current,
        )
    };

    // 新任务或完整版本、预热切换到分块均不等普通通知。
    assert!(shot_refresh_due(None, start, None, page(3)));
    assert!(shot_refresh_due(None, start, page(15), None));
    assert!(due(1, training, page(1)));
    assert!(!due(49, page(1), page(8)));
    assert!(due(50, page(1), page(9)));
    assert!(!due(99, None, None));
    assert!(due(100, None, None));
    assert!(!due(99, Some(PageProgress::Training(1)), training));
}

#[test]
fn active_and_parked_lights_report_rebind_separately() -> Result<()> {
    let mut w = World::new();
    let mut count = 0;
    let commit = |calls: &mut usize, _: &World| {
        *calls += 1;
        Ok(false)
    };
    let skip = |_: &mut World, _: &mut usize| panic!("未重建不能重绑");
    assert_eq!(
        publish_light(None, None, &mut w, commit, skip)?,
        (false, None)
    );
    assert_eq!(
        publish_light(None, Some(&mut count), &mut w, commit, skip)?,
        (false, None)
    );
    assert_eq!(count, 1);
    let (rebuilt, warning) = publish_light(
        Some(&mut count),
        None,
        &mut w,
        |calls, _| {
            *calls += 1;
            Ok(true)
        },
        |_, _| anyhow::bail!("表面绑定已失效"),
    )?;
    assert_eq!(count, 2);
    assert!(rebuilt && warning.unwrap().contains("表面绑定已失效"));
    let failed = publish_light(
        None,
        Some(&mut count),
        &mut w,
        |_, _| anyhow::bail!("提交失败"),
        skip,
    );
    assert_eq!(failed.unwrap_err().to_string(), "提交失败");
    Ok(())
}

/// 非八对齐尺寸、独立调宽、折角阈值、跨帧复用与重分配都走设备；
/// 黑底上红通道的线性积分是笔触的实际覆盖宽度，不用颜色阈值估宽。
#[test]
#[ignore = "需要 GPU，测量选择线的覆盖宽度及独立显隐"]
fn outline_layer_coverage() -> Result<()> {
    use glam::{Mat4, Vec3};
    use rayweft_view::{
        camera::Orbit,
        device::{self, Workload},
        extract::{Batch, RasterData, Vertex},
        hierarchy::Trees,
        preview::{
            Mesh, Preview,
            outline::{Outline, Scene, Style},
        },
        scene::{Geometry, Node},
    };
    use wgpu as w;
    let gpu = device::open(Workload::Raster, None, |_| {})?;
    let (d, q) = (&gpu.device, &gpu.queue);
    let pipelines = device::pipelines(&gpu);
    let format = w::TextureFormat::Rgba8UnormSrgb;
    let preview = Preview::new(&pipelines, q, format);
    let mut world = World::new();
    let id = world
        .spawn((
            Node {
                local: Mat4::IDENTITY,
                global: Mat4::IDENTITY,
                parent: None,
                source_index: 0,
            },
            Geometry([].into()),
        ))
        .id();
    // 两侧斜率 ±0.5，二面转角约 53.13°。
    let vertices = [
        [-1., -1., 0.],
        [-1., 1., 0.],
        [0., -1., 0.5],
        [0., 1., 0.5],
        [1., -1., 0.],
        [1., 1., 0.],
    ]
    .map(|position| Vertex {
        position,
        color: [0.; 3],
        uv: [0.; 2],
    })
    .to_vec();
    let data = RasterData {
        vertices,
        indices: vec![0, 2, 3, 0, 3, 1, 2, 4, 5, 2, 5, 3],
        batches: vec![Batch {
            indices: 0..12,
            instances: 0..1,
            image: None,
        }],
        transforms: vec![Mat4::IDENTITY.to_cols_array_2d()],
        entities: vec![id],
        min: -Vec3::ONE,
        max: Vec3::ONE,
        triangles: 4,
    };
    let meshes = [Mesh::from_snapshot(d, &data)?];
    let mut outline = Outline::default();
    outline.sync(0, &Trees, &mut world, std::iter::once(id), &meshes);
    let mut render = |style: Style, [width, height]: [u32; 2], distance: f32| -> Result<[f32; 2]> {
        let camera = Orbit::fit(data.min, data.max, 1.)
            .look_at(distance * Vec3::Z, Vec3::ZERO)?
            .with_vertical_fov(53.130104)?;
        let target = d.create_texture(&w::TextureDescriptor {
            label: Some("selection coverage"),
            size: w::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: w::TextureDimension::D2,
            format,
            usage: w::TextureUsages::COPY_SRC | w::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let color = target.create_view(&Default::default());
        let mut encoder = d.create_command_encoder(&Default::default());
        outline.draw(
            Scene {
                pipelines: &pipelines,
                queue: q,
                preview: &preview,
                meshes: &meshes,
                format,
                size: [width, height],
                camera,
                style,
            },
            &mut encoder,
            &color,
        );
        let image = crate::export::readback(d, q, encoder, &target)?;
        let sum = |x: u32| {
            (x - 4..x + 4)
                .map(|i| {
                    let r = f32::from(image.get_pixel(i, height / 2)[0]) / 255.;
                    if r <= 0.04045 {
                        r / 12.92
                    } else {
                        ((r + 0.055) / 1.055).powf(2.4)
                    }
                })
                .sum::<f32>()
        };
        Ok([
            sum(width / 2 - (height as f32 / distance).round() as u32),
            sum(width / 2),
        ])
    };
    let size = [375, 251];
    let style = Style {
        contour: 2.1,
        crease: 1.25,
        crease_opacity: 1.,
        ..Default::default()
    };
    for widths in [
        render(style, size, 4.)?,
        render(style, size, 4.)?,
        render(style, [512, 300], 6.)?,
    ] {
        eprintln!("coverage_px={widths:?}");
        assert!(
            (widths[0] - style.contour).abs() < 0.05 && (widths[1] - style.crease).abs() < 0.05
        );
    }
    let only_a = render(
        Style {
            angle: 60.,
            contour: 3.,
            ..style
        },
        size,
        4.,
    )?;
    let only_b = render(
        Style {
            contour: 0.,
            crease_opacity: 0.5,
            ..style
        },
        size,
        4.,
    )?;
    assert!(
        (only_a[0] - 3.).abs() < 0.05 && only_a[1] == 0.,
        "{only_a:?}"
    );
    assert!(
        only_b[0] == 0. && (only_b[1] - 0.625).abs() < 0.04,
        "{only_b:?}"
    );
    assert_eq!(
        render(
            Style {
                crease: 0.,
                contour_opacity: 0.,
                ..style
            },
            size,
            4.
        )?,
        [0., 0.]
    );
    Ok(())
}

/// 对照组每次全屏重算两层：只保留当前快照，故意不提供局部包围盒。
/// 实验组跨帧持有状态，包括离屏期间只移动遮挡者，以及原地切换选择。
#[test]
#[ignore = "需要 GPU，逐字节对照局部与全屏描边"]
fn outline_region_matches_full_frame() -> Result<()> {
    use glam::{Mat4, Quat, Vec3};
    use rayweft_view::{
        camera::Orbit,
        device::{self, Workload},
        hierarchy::Trees,
        preview::{
            Mesh, Preview,
            outline::{Outline, Scene, Style},
        },
        scene::{Document, Geometry, Node, Primitive},
    };
    use wgpu as w;
    let gpu = device::open(Workload::Raster, None, |_| {})?;
    let (d, q) = (&gpu.device, &gpu.queue);
    let pipelines = device::pipelines(&gpu);
    let format = w::TextureFormat::Rgba8UnormSrgb;
    let preview = Preview::new(&pipelines, q, format);
    let geometry = Geometry(
        vec![Primitive {
            positions: vec![
                [-1., -1., 0.],
                [-1., 1., 0.],
                [0., -1., 0.6],
                [0., 1., 0.6],
                [1., -1., 0.],
                [1., 1., 0.],
            ],
            indices: vec![0, 2, 3, 0, 3, 1, 2, 4, 5, 2, 5, 3],
            uv: vec![],
            normals: vec![],
            material: None,
            image: None,
            color: [1.; 4],
        }]
        .into(),
    );
    let mut doc = Document {
        world: World::new(),
        render_asset: None,
        images: Default::default(),
    };
    let mut reference = World::new();
    let mut add = |source_index, position| {
        let global = Mat4::from_translation(position);
        let node = || Node {
            source_index,
            local: global,
            global,
            parent: None,
        };
        let id = doc.world.spawn((node(), geometry.clone())).id();
        let other = reference.spawn((node(), Geometry([].into()))).id();
        assert_eq!(id, other);
        id
    };
    let a = add(0, Vec3::ZERO);
    let b = add(1, Vec3::new(1.2, 0., 1.));
    let meshes = [Mesh::from_snapshot(d, &doc.extract()?)?];
    let camera = Orbit::fit(-Vec3::splat(4.), Vec3::splat(4.), 1.)
        .look_at(Vec3::Z * 4., Vec3::ZERO)?
        .with_vertical_fov(53.130104)?;
    let mut cropped = Outline::default();
    let mut full = Outline::default();
    let mut pixels = 0;
    let mut frames = 0;
    let mut check =
        |roots: &[_], size: [u32; 2], style: Style, change: Option<(_, Mat4)>| -> Result<usize> {
            if let Some((id, m)) = change {
                doc.world.get_mut::<Node>(id).unwrap().global = m;
                assert_eq!(
                    meshes[0].update_instances(q, &doc.world, &[id], |e, _| cropped.moved(e)),
                    1
                );
            }
            cropped.sync(1, &Trees, &mut doc.world, roots.iter().copied(), &meshes);
            full.reset();
            full.sync(1, &Trees, &mut reference, roots.iter().copied(), &meshes);
            let render = |o: &mut Outline| {
                let t = d.create_texture(&w::TextureDescriptor {
                    label: Some("outline differential"),
                    size: w::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: w::TextureDimension::D2,
                    format,
                    usage: w::TextureUsages::COPY_SRC | w::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                });
                let mut enc = d.create_command_encoder(&Default::default());
                o.draw(
                    Scene {
                        pipelines: &pipelines,
                        queue: q,
                        preview: &preview,
                        meshes: &meshes,
                        format,
                        size,
                        camera,
                        style,
                    },
                    &mut enc,
                    &t.create_view(&Default::default()),
                );
                crate::export::readback(d, q, enc, &t)
            };
            let want = render(&mut full)?;
            let got = render(&mut cropped)?;
            frames += 1;
            pixels += size[0] * size[1];
            if let Some((x, y, p)) = want
                .enumerate_pixels()
                .find(|(x, y, p)| **p != *got.get_pixel(*x, *y))
            {
                anyhow::bail!(
                    "帧 {frames} 点 ({x},{y}) 全屏 {p:?} 局部 {:?}",
                    got.get_pixel(x, y)
                );
            }
            // 遮挡者移开时同一批轮廓会变亮，非零像素数量未必增加。
            // 在透明黑底上累计橙线红通道，比较笔触强度；上方仍逐字节对照。
            Ok(got.pixels().map(|p| usize::from(p[0])).sum())
        };
    let size = [513, 309];
    let style = Style::default();
    let pose = |x, y| Mat4::from_translation(Vec3::new(x, y, 0.));
    let initial = check(&[a], size, style, None)?;
    assert!(initial > 100 * 255);
    assert_eq!(check(&[a], size, style, None)?, initial);
    let wide = Style {
        contour: 3.,
        crease: 3.,
        ..style
    };
    assert!(check(&[a], size, wide, None)? > initial);
    for i in -12..=12 {
        let t = i as f32 * 0.3;
        let m = Mat4::from_scale_rotation_translation(
            Vec3::new(-0.62, 0.83, 0.5),
            Quat::from_rotation_z(t * 0.6) * Quat::from_rotation_y(0.32),
            Vec3::new(t, 2.0 * t.sin(), 0.),
        );
        check(&[a], size, wide, Some((a, m)))?;
    }
    assert_eq!(check(&[a], size, style, Some((a, pose(50., 0.))))?, 0);
    assert_eq!(check(&[a], size, style, Some((b, pose(-50., 0.))))?, 0);
    assert_eq!(check(&[a], size, style, None)?, 0);
    assert!(check(&[a], size, style, Some((a, Mat4::IDENTITY)))? > initial);
    assert!(check(&[a, b], size, style, Some((b, pose(-2.2, 0.))))? > initial);
    assert!(check(&[b], [384, 254], wide, None)? > 0);
    assert!(check(&[a], [384, 254], wide, None)? > 0);
    assert!(check(&[a], size, style, Some((a, pose(3.6, -2.1))))? > 0);
    eprintln!("outline_diff_ok frames={frames} pixels={pixels}");
    Ok(())
}
