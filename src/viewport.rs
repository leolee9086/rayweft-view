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

pub struct Graphics {
    pub instance: w::Instance,
    pub adapter: w::Adapter,
    pub device: w::Device,
    pub queue: w::Queue,
    pub hwrt: bool,
}
pub struct Viewport {
    pub panel: Option<crate::panel::Panel>,
    pub window: Arc<Window>,
    instance: w::Instance,
    device: w::Device,
    queue: w::Queue,
    pub gpu: Option<Gpu>,
    pub transfer_gate: Option<Arc<std::sync::Mutex<()>>>,
    pub trace: Option<Box<Trace>>,
    pub enabled: bool,
    last_camera: Option<Orbit>,
    pub samples: u32,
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
    pub fn new(window: Arc<Window>, gpu: Graphics) -> Result<Self> {
        let started = std::time::Instant::now();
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
        let acquired = started.elapsed();
        surface.configure(&gpu.device, &config);
        let configured = started.elapsed();
        let preview = Preview::new(&gpu.device, &gpu.queue, config.format);
        let depth = Preview::depth(&gpu.device, extent(&config));
        println!(
            "surface_acquire={acquired:?} configure={:?} preview_pipeline={:?}",
            configured - acquired,
            started.elapsed() - configured
        );
        Ok(Self {
            panel: None,
            window,
            device: gpu.device.clone(),
            queue: gpu.queue.clone(),
            instance: gpu.instance.clone(),
            enabled: gpu.hwrt,
            last_camera: None,
            samples: 0,
            gpu: None,
            transfer_gate: None,
            trace: None,
            presenter: None,
            surface,
            config,
            preview,
            depth,
            mesh: None,
        })
    }
    pub fn toggle_panel(&mut self, show: bool) {
        if let Some(panel) = &mut self.panel {
            panel.open = show || !panel.open;
        } else {
            self.panel = Some(crate::panel::Panel::new(
                &self.window,
                &self.device,
                self.config.format,
            ));
        }
        self.window.request_redraw();
    }
    pub fn invalidate(&mut self) {
        self.samples = 0;
        self.window.request_redraw();
    }
    /// 只用于 --measure-open，等待已提交的实际绘制完成，不做 CPU 像素回读。
    pub fn finish_measurement(&self) -> Result<()> {
        self.device.poll(w::PollType::wait_indefinitely())?;
        Ok(())
    }
    /// 退出时仍持有原生窗口和交换链。先排空最后几次提交，再按渲染依赖顺序
    /// 销毁场景和窗口资源，不让设备析构承担仍在飞行的帧。
    pub fn shutdown(mut self, start: std::time::Instant, log: bool) {
        if let Err(e) = self.device.poll(w::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(3)),
        }) {
            eprintln!("退出排空队列: {e}");
        }
        if log {
            println!("queue_drained={:?}", start.elapsed());
        }
        drop(self.trace.take());
        if log {
            println!("scene_dropped={:?}", start.elapsed());
        }
        drop((
            self.panel.take(),
            self.presenter.take(),
            self.preview,
            self.depth,
            self.mesh.take(),
            self.gpu.take(),
        ));
        if log {
            println!("preview_dropped={:?}", start.elapsed());
        }
        drop(self.surface);
        // 交换链不再引用窗口，先交还视口的窗口引用，再销毁设备。
        drop(self.window);
        if log {
            println!("surface_dropped={:?}", start.elapsed());
        }
        drop(self.queue);
        drop(self.device);
        if log {
            println!("device_dropped={:?}", start.elapsed());
        }
    }
    pub fn settled(&self) -> bool {
        self.samples >= 128
    }
    pub fn resize(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        if size.width != self.config.width || size.height != self.config.height {
            self.invalidate();
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device, &self.config);
            self.depth = Preview::depth(&self.device, extent(&self.config));
        }
        self.window.request_redraw();
    }
    pub fn texture(&mut self, id: usize, img: &image::RgbaImage) {
        if let Some(mesh) = &mut self.mesh
            && img.width().max(img.height()) <= self.device.limits().max_texture_dimension_2d
        {
            mesh.textures
                .insert(id, self.preview.texture(&self.device, &self.queue, img));
            self.window.request_redraw();
        }
    }
    pub fn upload(&mut self, data: &RasterData) -> Result<()> {
        let mesh = Mesh::from_snapshot(&self.device, data)?;
        self.mesh = Some(mesh);
        self.window.request_redraw();
        Ok(())
    }
    /// 仅用户请求截图时，使用与窗口相同的渲染通道重画至可读纹理。
    pub fn capture(&mut self, camera: &Orbit) -> Result<image::RgbaImage> {
        self.capture_frame(camera, None)
    }
    pub fn capture_frame(
        &mut self,
        camera: &Orbit,
        ui: Option<(
            Option<&rayweft_view::environment::Lighting>,
            Option<&rayweft_material_panel::PanelClient>,
        )>,
    ) -> Result<image::RgbaImage> {
        let size = extent(&self.config);
        let target = self.device.create_texture(&w::TextureDescriptor {
            label: Some("capture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: w::TextureDimension::D2,
            format: self.config.format,
            usage: w::TextureUsages::COPY_SRC | w::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let color = target.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if let Some(trace) = self.trace.as_ref().filter(|_| self.enabled) {
            self.presenter
                .as_mut()
                .context("wait for first RT frame")?
                .draw(
                    &self.device,
                    &mut encoder,
                    &trace.core.targets.out,
                    size.width,
                    &color,
                );
        } else {
            self.preview.update_camera(
                &self.queue,
                camera.matrix(size.width as f32 / size.height as f32),
            );
            self.preview.draw(
                &mut encoder,
                &color,
                &self.depth,
                self.mesh.as_ref().context("no model")?,
            );
        }
        if let Some((sky, materials)) = ui
            && let Some(panel) = &mut self.panel
        {
            self.queue.submit([encoder.finish()]);
            panel.paint(
                &self.window,
                &self.device,
                &self.queue,
                &color,
                sky,
                materials.map(|m| (m, self.enabled)),
            );
            encoder = self.device.create_command_encoder(&Default::default());
        }
        crate::export::readback(&self.device, &self.queue, encoder, &target)
    }
    fn acquire(&mut self) -> Result<Option<w::SurfaceTexture>> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(None);
        }
        match self.surface.get_current_texture() {
            Frame::Success(t) | Frame::Suboptimal(t) => Ok(Some(t)),
            Frame::Occluded => Ok(None),
            Frame::Timeout => {
                self.window.request_redraw();
                Ok(None)
            }
            Frame::Outdated | Frame::Lost => {
                self.surface = self.instance.create_surface(self.window.clone())?;
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                Ok(None)
            }
            Frame::Validation => bail!("surface validation failed"),
        }
    }
    pub fn present_loading(&mut self) -> Result<()> {
        if self.panel.is_none() {
            return Ok(());
        }
        let Some(frame) = self.acquire()? else {
            return Ok(());
        };
        let color = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let _pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
                label: Some("loading"),
                color_attachments: &[Some(w::RenderPassColorAttachment {
                    view: &color,
                    resolve_target: None,
                    depth_slice: None,
                    ops: w::Operations {
                        load: w::LoadOp::Clear(w::Color {
                            r: 0.035,
                            g: 0.043,
                            b: 0.06,
                            a: 1.,
                        }),
                        store: w::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
        self.queue.submit([encoder.finish()]);
        if let Some(panel) = &mut self.panel {
            panel.paint(&self.window, &self.device, &self.queue, &color, None, None);
        }
        self.window.pre_present_notify();
        self.queue.present(frame);
        Ok(())
    }
    pub fn present(
        &mut self,
        camera: &Orbit,
        sky: Option<&rayweft_view::environment::Lighting>,
        materials: Option<&rayweft_material_panel::PanelClient>,
    ) -> Result<bool> {
        // 只在后台建场时竞争；不能拿着交换链帧等待另一个线程的提交。
        let gate = self.transfer_gate.clone().filter(|_| self.trace.is_none());
        let _lease = match gate.as_ref().map(|gate| gate.try_lock()) {
            Some(Err(std::sync::TryLockError::WouldBlock)) => return Ok(false),
            Some(Err(std::sync::TryLockError::Poisoned(e))) => Some(e.into_inner()),
            Some(Ok(lock)) => Some(lock),
            None => None,
        };
        let Some(frame) = self.acquire()? else {
            return Ok(false);
        };
        let Some(mesh) = &self.mesh else {
            return Ok(false);
        };
        let color = frame.texture.create_view(&Default::default());
        if self.last_camera != Some(*camera) {
            self.samples = 0;
            self.last_camera = Some(*camera);
        }
        let settled = self.settled();
        if let Some(trace) = self.trace.as_mut().filter(|_| self.enabled) {
            let width = self.config.width;
            trace.update(*camera, [width, self.config.height])?;
            let presenter = self
                .presenter
                .get_or_insert_with(|| Presenter::new(&self.device, self.config.format));
            if settled {
                // 窗口遮挡恢复或仅有面板变化时复用最后的 GPU 输出，禁止继续注入随机样本。
                let mut encoder = self.device.create_command_encoder(&Default::default());
                presenter.draw(
                    &self.device,
                    &mut encoder,
                    &trace.core.targets.out,
                    width,
                    &color,
                );
                self.queue.submit([encoder.finish()]);
            } else {
                trace.core.render(1, |encoder, out| {
                    presenter.draw(&self.device, encoder, out, width, &color)
                });
                self.samples += 1;
            }
        } else {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.preview.update_camera(
                &self.queue,
                camera.matrix(self.config.width as f32 / self.config.height as f32),
            );
            self.preview.draw(&mut encoder, &color, &self.depth, mesh);
            self.queue.submit([encoder.finish()]);
        }
        if let Some(panel) = &mut self.panel {
            panel.paint(
                &self.window,
                &self.device,
                &self.queue,
                &color,
                sky,
                materials.map(|m| (m, self.enabled && self.trace.is_some())),
            );
        }
        self.window.pre_present_notify();
        self.queue.present(frame);
        Ok(true)
    }
}
