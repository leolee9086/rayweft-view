//! 快速导出：无需创建桌面窗口、交换链、实时光追模块和后台管线。
use anyhow::{Context, Result, ensure};
use rayweft_view::{
    camera::Orbit,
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

async fn graphics() -> Result<(w::Device, w::Queue)> {
    let mut desc = w::InstanceDescriptor::new_without_display_handle();
    let forced = w::Backends::from_env();
    desc.backends = forced.unwrap_or(w::Backends::VULKAN);
    let options = w::RequestAdapterOptions {
        power_preference: w::PowerPreference::HighPerformance,
        ..Default::default()
    };
    let adapter = match w::Instance::new(desc).request_adapter(&options).await {
        Ok(adapter) => adapter,
        Err(_) if forced.is_none() => {
            w::Instance::new(w::InstanceDescriptor::new_without_display_handle())
                .request_adapter(&options)
                .await?
        }
        Err(e) => return Err(e.into()),
    };
    let limits = adapter.limits();
    let required_limits = w::Limits {
        max_texture_dimension_2d: limits.max_texture_dimension_2d,
        max_buffer_size: limits.max_buffer_size,
        ..Default::default()
    };
    Ok(adapter
        .request_device(&w::DeviceDescriptor {
            required_limits,
            ..Default::default()
        })
        .await?)
}

pub fn export(importer: &Importers, path: &Path, out: &Path, start: Instant) -> Result<()> {
    let ((raster, images), (device, queue, preview)) = std::thread::scope(|scope| -> Result<_> {
        let graphics = scope.spawn(|| -> Result<_> {
            let (device, queue) = pollster::block_on(graphics())?;
            let preview = Preview::new(&device, &queue, w::TextureFormat::Rgba8UnormSrgb);
            println!("device_ready={:?}", start.elapsed());
            Ok((device, queue, preview))
        });
        let mut doc = importer.open(path)?;
        let asset = doc.render_asset.clone();
        let images = std::mem::take(&mut doc.images);
        let (raster, decoded) = rayon::join(
            || doc.extract(),
            || {
                use rayon::prelude::*;
                images
                    .into_par_iter()
                    .map(|(id, bytes)| {
                        Ok((
                            id,
                            rayweft_view::scene::preview_pixels(asset.as_deref(), id, &bytes)?,
                        ))
                    })
                    .collect::<Result<Vec<_>>>()
            },
        );
        println!("geometry_and_textures={:?}", start.elapsed());
        Ok((
            (raster?, decoded?),
            graphics
                .join()
                .map_err(|_| anyhow::anyhow!("GPU initialization failed"))??,
        ))
    })?;
    let mut mesh = Mesh::from_snapshot(&device, &raster)?;
    for (id, img) in images {
        ensure!(
            img.width().max(img.height()) <= device.limits().max_texture_dimension_2d,
            "texture exceeds GPU limits"
        );
        mesh.textures
            .insert(id, preview.texture(&device, &queue, &img));
    }
    let size = w::Extent3d {
        width: 1100,
        height: 720,
        depth_or_array_layers: 1,
    };
    let aspect = size.width as f32 / size.height as f32;
    preview.update_camera(
        &queue,
        Orbit::fit(raster.min, raster.max, aspect).matrix(aspect),
    );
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
    Ok(())
}
