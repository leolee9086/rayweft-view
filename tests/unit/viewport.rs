use super::publish_light;
use anyhow::Result;
use bevy_ecs::world::World;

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
