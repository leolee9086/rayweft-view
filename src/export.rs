//! 快速导出：无需创建桌面窗口、交换链、实时光追模块和后台管线。
use anyhow::{Context, Result, ensure};
use rayweft_view::{
    camera::Frame,
    import::Importers,
    preview::{Mesh, Preview},
};
use std::{path::Path, time::Instant};
use wgpu as w;

pub fn readback(
    device: &w::Device,
    queue: &w::Queue,
    mut encoder: w::CommandEncoder,
    target: &w::Texture,
) -> Result<image::RgbaImage> {
    let size = target.size();
    let stride = (size.width * 4).next_multiple_of(w::COPY_BYTES_PER_ROW_ALIGNMENT);
    let read = device.create_buffer(&w::BufferDescriptor {
        label: Some("capture readback"),
        size: u64::from(stride) * u64::from(size.height),
        usage: w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        w::TexelCopyBufferInfo {
            buffer: &read,
            layout: w::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..).map_async(w::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device.poll(w::PollType::wait_indefinitely())?;
    rx.recv()??;
    let mapped = read.slice(..).get_mapped_range()?;
    let mut img = image::RgbaImage::new(size.width, size.height);
    for (dst, src) in img
        .as_mut()
        .chunks_exact_mut(size.width as usize * 4)
        .zip(mapped.chunks_exact(stride as usize))
    {
        dst.copy_from_slice(&src[..dst.len()]);
    }
    if target.format() == w::TextureFormat::Bgra8UnormSrgb {
        for p in img.pixels_mut() {
            p.0.swap(0, 2);
        }
    }
    Ok(img)
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewOptions {
    #[serde(flatten)]
    view: crate::camera_options::CameraOptions,
    width: u32,
    height: u32,
}

impl PreviewOptions {
    pub fn parse(args: impl Iterator<Item = std::ffi::OsString>) -> Result<Self> {
        let mut args = args.map(|s| s.to_string_lossy().into_owned());
        let mut values = serde_json::json!({"width":1100,"height":720});
        while let Some(arg) = args.next() {
            let key = arg.strip_prefix("--").context("预览参数应以 -- 开头")?.replace('-', "_");
            let take = || args.next().with_context(|| format!("{arg} 缺少参数"));
            values[key.as_str()] = crate::camera_options::camera_arg(&key, take)?
                .with_context(|| format!("无效预览参数 {arg}"))?;
        }
        let opt: Self = serde_json::from_value(values)?;
        ensure!(
            (1..=8192).contains(&opt.width) && (1..=8192).contains(&opt.height),
            "预览每边为 1 至 8192 像素"
        );
        Ok(opt)
    }
}

pub fn export(
    importer: &Importers,
    path: &Path,
    out: &Path,
    options: PreviewOptions,
    start: Instant,
    factory: Option<rayweft_render_device_api::Factory>,
) -> Result<()> {
    ensure!(!out.try_exists()?, "目标已存在，请使用新文件名");
    let aspect = options.width as f32 / options.height as f32;
    let ((raster, images, camera), (device, queue, preview)) =
        std::thread::scope(|scope| -> Result<_> {
            let graphics = scope.spawn(|| -> Result<_> {
                use rayweft_view::device::{self, Workload};
                let gpu = device::open(Workload::Raster, factory, |_| {})?;
                let preview = Preview::new(
                    &device::pipelines(&gpu),
                    &gpu.queue,
                    w::TextureFormat::Rgba8UnormSrgb,
                );
                println!("device_ready={:?}", start.elapsed());
                Ok((gpu.device, gpu.queue, preview))
            });
            let mut doc = importer.open(path)?;
            let raster = doc.extract()?;
            let camera = options.view.resolve(doc.views(), raster.min, raster.max, aspect)?;
            println!("geometry_and_textures={:?}", start.elapsed());
            Ok((
                (raster, doc.images, camera),
                graphics
                    .join()
                    .map_err(|_| anyhow::anyhow!("GPU initialization failed"))??,
            ))
        })?;
    let mut mesh = Mesh::from_snapshot(&device, &raster)?;
    for (id, img) in images {
        ensure!(
            img.pixels().width().max(img.pixels().height())
                <= device.limits().max_texture_dimension_2d,
            "texture exceeds GPU limits"
        );
        mesh.textures
            .insert(id, preview.albedo(&device, &queue, &img)?);
    }
    let size = w::Extent3d {
        width: options.width,
        height: options.height,
        depth_or_array_layers: 1,
    };
    preview.update_camera(&queue, camera.matrix(aspect));
    let target = device.create_texture(&w::TextureDescriptor {
        label: Some("export"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: w::TextureDimension::D2,
        format: w::TextureFormat::Rgba8UnormSrgb,
        usage: w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    preview.draw(
        &mut encoder,
        &target.create_view(&Default::default()),
        &Preview::depth(&device, size),
        &mesh,
    );
    let img = readback(&device, &queue, encoder, &target).context("preview readback")?;
    println!("preview_readback={:?}", start.elapsed());
    crate::save_png(out, img)?;
    println!("png_ready={:?}", start.elapsed());
    println!("{}", serde_json::json!({"shot":options.view.shot, "view":Frame::capture(camera, aspect)?}));
    Ok(())
}
