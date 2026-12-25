//! 快速导出：无需创建桌面窗口、交换链、实时光追模块和后台管线。
use anyhow::{Context, Result, ensure};
use rayweft_view::{
    camera::Frame,
    import::Importers,
    preview::{CapLayer, Mesh, Preview},
};
use std::{path::Path, time::Instant};
use wgpu as w;

pub use rayweft_view::preview::readback;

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
            let key = arg
                .strip_prefix("--")
                .context("预览参数应以 -- 开头")?
                .replace('-', "_");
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
    let output = rayweft_output::Target::new_file(out)?;
    let aspect = options.width as f32 / options.height as f32;
    let ((raster, images, camera, visibility, caps), (device, queue, preview)) =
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
            let camera = options
                .view
                .resolve(&doc.views(), raster.min, raster.max, aspect)?;
            let visibility = doc.shot_visibility(options.view.shot)?;
            let caps = visibility
                .as_ref()
                .map(|v| v.caps(&doc.world))
                .transpose()?
                .unwrap_or_default();
            println!("geometry_and_textures={:?}", start.elapsed());
            Ok((
                (raster, doc.images, camera, visibility, caps),
                graphics
                    .join()
                    .map_err(|_| anyhow::anyhow!("GPU initialization failed"))??,
            ))
        })?;
    let mut mesh = Mesh::from_snapshot(&device, &raster)?;
    mesh.sync_visibility(&device, &queue, &preview, visibility.as_ref(), |_| {})?;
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
    let mut sections = CapLayer::default();
    sections.upload(caps, &preview, &device, &queue)?;
    preview.draw_scene(
        &mut encoder,
        &target.create_view(&Default::default()),
        &Preview::depth(&device, size),
        std::slice::from_ref(&mesh),
        sections.mesh(),
    );
    let img = readback(&device, &queue, encoder, &target).context("preview readback")?;
    println!("preview_readback={:?}", start.elapsed());
    crate::publish_png(&output, img)?;
    println!("png_ready={:?}", start.elapsed());
    println!(
        "{}",
        serde_json::json!({"shot":options.view.shot, "view":Frame::capture(camera, aspect)?})
    );
    Ok(())
}
