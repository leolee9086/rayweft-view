use crate::viewport::{Viewport, configure_surface};
use anyhow::{Context, Result};
use std::sync::Arc;
use winit::{event::WindowEvent, event_loop::ActiveEventLoop, window::Window};
pub struct ToolWindow {
    pub window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
}
impl ToolWindow {
    pub fn new(el: &ActiveEventLoop, v: &Viewport, title: &str) -> Result<Self> {
        use winit::raw_window_handle::HasWindowHandle;
        // 在事件线程向本视口借用句柄。本次创建后不缓存它，重开时重新取。
        let owner = v
            .window
            .window_handle()
            .context("无法取得工具窗所属的视口")?;
        let window = Arc::new(
            el.create_window(
                crate::window_group::tool_attributes(title, owner.as_raw())?
                    .with_min_inner_size(winit::dpi::LogicalSize::new(320., 360.))
                    .with_inner_size(winit::dpi::LogicalSize::new(410., 660.)),
            )?,
        );
        let surface = v.instance.create_surface(window.clone())?;
        let s = window.inner_size();
        let mut config = surface
            .get_default_config(&v.adapter, s.width.max(1), s.height.max(1))
            .context("工具窗适配器不可用")?;
        config.format = surface
            .get_capabilities(&v.adapter)
            .formats
            .into_iter()
            .find(|f| f.is_srgb())
            .unwrap_or(config.format);
        configure_surface(&surface, &v.device, &config);
        let renderer = egui_wgpu::Renderer::new(&v.device, config.format, Default::default());
        let state = crate::panel::egui_state(&window);
        window.request_redraw();
        Ok(Self {
            window,
            surface,
            config,
            renderer,
            state,
        })
    }
    pub fn context(&self) -> &egui::Context {
        self.state.egui_ctx()
    }
    pub fn event(&mut self, event: &WindowEvent) {
        let r = self.state.on_window_event(&self.window, event);
        if r.repaint && !matches!(event, WindowEvent::RedrawRequested) {
            self.window.request_redraw();
        }
    }
    pub fn draw(
        &mut self,
        gpu: &(wgpu::Instance, wgpu::Device, wgpu::Queue),
        mut show: impl FnMut(&mut egui::Ui),
    ) -> Result<bool> {
        use wgpu::CurrentSurfaceTexture as Frame;
        let window = &self.window;
        let s = window.inner_size();
        if s.width == 0 || s.height == 0 {
            return Ok(false);
        }
        if (s.width, s.height) != (self.config.width, self.config.height) {
            self.config.width = s.width;
            self.config.height = s.height;
            configure_surface(&self.surface, &gpu.1, &self.config);
        }
        let t = match self.surface.get_current_texture() {
            Frame::Success(t) | Frame::Suboptimal(t) => t,
            Frame::Occluded => return Ok(false),
            Frame::Lost | Frame::Outdated => {
                self.surface = gpu.0.create_surface(window.clone())?;
                configure_surface(&self.surface, &gpu.1, &self.config);
                window.request_redraw();
                return Ok(false);
            }
            Frame::Timeout => {
                window.request_redraw();
                return Ok(false);
            }
            Frame::Validation => anyhow::bail!("工具窗呈现失败"),
        };
        let raw = self.state.take_egui_input(window);
        let ctx = self.state.egui_ctx().clone();
        let mut output = ctx.run_ui(raw, |root| crate::panel::tool_panel(root, &mut show));
        self.state
            .handle_platform_output(window, std::mem::take(&mut output.platform_output));
        if ctx.has_requested_repaint() {
            window.request_redraw();
        }
        let color = t.texture.create_view(&Default::default());
        crate::panel::submit(
            &mut self.renderer,
            s,
            &ctx,
            output,
            crate::panel::PaintTarget {
                device: &gpu.1,
                queue: &gpu.2,
                color: &color,
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            },
        );
        window.pre_present_notify();
        gpu.2.present(t);
        Ok(true)
    }
}
