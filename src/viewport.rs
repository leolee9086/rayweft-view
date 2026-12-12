use crate::present::Presenter;
use anyhow::{Context, Result, bail};
use rayweft_view::trace::Trace;
use rayweft_view::{
    camera::Orbit,
    preview::{Mesh, Preview},
    scene::RasterData,
};
use std::sync::Arc;
use threert_render::gpu::Gpu;
use wgpu::{self as w, CurrentSurfaceTexture as Frame};
use winit::window::Window;

pub struct Viewport {
    pub window: Arc<Window>,
    instance: w::Instance,
    device: w::Device,
    queue: w::Queue,
    pub gpu: Option<Gpu>,
    pub trace: Option<Box<Trace>>,
    pub enabled: bool,
    presenter: Option<Presenter>,
    surface: w::Surface<'static>,
    config: w::SurfaceConfiguration,
    preview: Preview,
    depth: w::TextureView,
    mesh: Option<Mesh>,
}
fn extent(config: &w::SurfaceConfiguration) -> w::Extent3d {
    w::Extent3d {
        width: config.width,
        height: config.height,
        depth_or_array_layers: 1,
    }
}
impl Viewport {
    pub fn new(window: Arc<Window>, gpu: Gpu) -> Result<Self> {
        let surface = gpu.instance.create_surface(window.clone())?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1))
            .context("adapter cannot present to window")?;
        config.format = surface
            .get_capabilities(&gpu.adapter)
            .formats
            .into_iter()
            .find(|f| f.is_srgb())
            .context("sRGB output unavailable")?;
        surface.configure(&gpu.device, &config);
        let preview = Preview::new(&gpu.device, config.format);
        let depth = Preview::depth(&gpu.device, extent(&config));
        Ok(Self {
            window,
            device: gpu.device.clone(),
            queue: gpu.queue.clone(),
            instance: gpu.instance.clone(),
            enabled: gpu.hwrt,
            gpu: Some(gpu),
            trace: None,
            presenter: None,
            surface,
            config,
            preview,
            depth,
            mesh: None,
        })
    }
    pub fn resize(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        if size.width != self.config.width || size.height != self.config.height {
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device, &self.config);
            self.depth = Preview::depth(&self.device, extent(&self.config));
        }
        self.window.request_redraw();
    }
    pub fn upload(&mut self, data: &RasterData) -> Result<()> {
        self.mesh = Some(Mesh::upload(&self.device, &data.vertices, &data.indices)?);
        self.window.request_redraw();
        Ok(())
    }
    pub fn present(&mut self, camera: &Orbit) -> Result<bool> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(false);
        }
        let Some(mesh) = &self.mesh else {
            return Ok(false);
        };
        let frame = match self.surface.get_current_texture() {
            Frame::Success(t) | Frame::Suboptimal(t) => t,
            Frame::Occluded => return Ok(false),
            Frame::Timeout => {
                self.window.request_redraw();
                return Ok(false);
            }
            Frame::Outdated | Frame::Lost => {
                self.surface = self.instance.create_surface(self.window.clone())?;
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                return Ok(false);
            }
            Frame::Validation => bail!("surface validation failed"),
        };
        let color = frame.texture.create_view(&Default::default());
        if let Some(trace) = self.trace.as_mut().filter(|_| self.enabled) {
            let width = self.config.width;
            trace.update(*camera, [width, self.config.height])?;
            let presenter = self
                .presenter
                .get_or_insert_with(|| Presenter::new(&self.device, self.config.format));
            trace.core.render(1, |encoder, out| {
                presenter.draw(&self.device, encoder, out, width, &color)
            });
        } else {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.preview.update_camera(
                &self.queue,
                camera.matrix(self.config.width as f32 / self.config.height as f32),
            );
            self.preview.draw(&mut encoder, &color, &self.depth, mesh);
            self.queue.submit([encoder.finish()]);
        }
        self.window.pre_present_notify();
        self.queue.present(frame);
        Ok(true)
    }
}
