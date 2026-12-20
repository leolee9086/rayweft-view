use crate::present::Presenter;
use anyhow::{Context, Result, bail};
use rayweft_view::trace::Trace;
use rayweft_view::{
    camera::Orbit,
    preview::{Mesh, Preview, outline},
    scene::RasterData,
};
use std::sync::Arc;
use threert_render::gpu::Gpu;
use wgpu::{self as w, CurrentSurfaceTexture as Frame};
use winit::window::Window;

use rayweft_render_device_api::{FramePass, Sources};
pub struct Graphics {
    pub provider: Option<Arc<rayweft_render_device_api::DeviceProvider>>,
    pub instance: w::Instance,
    pub adapter: w::Adapter,
    pub pipelines: rayweft_render_device_api::Pipelines,
    // 窗口若晚于光追准备完成，最后一个批次由预览与呈现管线共同结束。
    pub startup: Option<threert_render::pipeline_cache::CacheBatch>,
    pub queue: w::Queue,
    pub hwrt: bool,
}
/// 请求属于当前文档，面板只接收快照，GPU 对象不进入 ECS。
#[derive(bevy_ecs::prelude::Resource)]
pub(crate) struct Enhancement {
    pub requested: bool,
    failure: Option<Arc<str>>,
}
pub struct EnhancementSnapshot {
    pub label: &'static str,
    pub requested: bool,
    pub failed: bool,
    pub status: Arc<str>,
}
pub struct Viewport {
    pub shot: Option<crate::photography::Shot>,
    provider: Option<Arc<rayweft_render_device_api::DeviceProvider>>,
    enhancement_document: Option<u64>,
    enhancement_failure: Option<Arc<str>>,
    pub panel: Option<crate::panel::Panel>,
    pub overlay: rayweft_status_overlay::Overlay,
    pub window: Arc<Window>,
    pub(crate) adapter: w::Adapter,
    pub(crate) instance: w::Instance,
    pub(crate) device: w::Device,
    pipelines: rayweft_render_device_api::Pipelines,
    pub(crate) queue: w::Queue,
    pub gpu: Option<Gpu>,
    pub transfer_gate: Option<Arc<std::sync::Mutex<()>>>,
    pub trace: Option<Box<Trace>>,
    pub detached: Option<Box<Trace>>,
    dirty: std::collections::HashSet<bevy_ecs::entity::Entity>,
    pub enabled: bool,
    last_camera: Option<Orbit>,
    pub samples: u32,
    enhancement: Option<Box<dyn FramePass>>,
    // 同一文档只缓存一份。休眠实例不参与任何呈现、截图或调度。
    parked: Option<Box<dyn FramePass>>,
    switch_started: Option<std::time::Instant>,
    presenter: Presenter,
    surface: w::Surface<'static>,
    config: w::SurfaceConfiguration,
    preview: Preview,
    outline: outline::Outline,
    depth: w::TextureView,
    meshes: Vec<Mesh>,
}
fn extent(config: &w::SurfaceConfiguration) -> w::Extent3d {
    w::Extent3d {
        width: config.width,
        height: config.height,
        depth_or_array_layers: 1,
    }
}
/// 异步建场未完成时只改文档；暂存管线也要跟随，以便解除隔离后显示最新值。
/// 提交失败要回滚；提交后的材质重绑失败只能报告警告，不能回退已生效的灯光。
fn publish_light<T>(
    active: Option<&mut T>,
    detached: Option<&mut T>,
    w: &mut bevy_ecs::world::World,
    commit: impl FnOnce(&mut T, &bevy_ecs::world::World) -> Result<bool>,
    rebind: impl FnOnce(&mut bevy_ecs::world::World, &mut T) -> Result<()>,
) -> Result<(bool, Option<String>)> {
    let Some(trace) = active.or(detached) else {
        return Ok((false, None));
    };
    let rebuilt = commit(trace, w)?;
    if rebuilt && let Err(e) = rebind(w, trace) {
        return Ok((true, Some(format!("灯光已更新，材质恢复失败：{e:#}"))));
    }
    Ok((rebuilt, None))
}

impl Viewport {
    pub fn new(
        window: Arc<Window>, gpu: Graphics, overlay: rayweft_status_overlay::Overlay,
        layer: rayweft_outline::Layer,
    ) -> Result<Self> {
        let started = std::time::Instant::now();
        let device = gpu.pipelines.device();
        anyhow::ensure!(
            gpu.hwrt
                && device
                    .features()
                    .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
            "需要支持 Vulkan 硬件光线查询的设备与驱动"
        );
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
        surface.configure(device, &config);
        let configured = started.elapsed();
        let preview = Preview::new(&gpu.pipelines, &gpu.queue, config.format);
        let presenter = Presenter::new(&gpu.pipelines, config.format);
        drop(gpu.startup);
        let depth = Preview::depth(device, extent(&config));
        println!(
            "surface_acquire={acquired:?} configure={:?} preview_pipeline={:?}",
            configured - acquired,
            started.elapsed() - configured
        );
        Ok(Self {
            panel: None,
            overlay,
            shot: None,
            window,
            adapter: gpu.adapter.clone(),
            device: device.clone(),
            pipelines: gpu.pipelines,
            queue: gpu.queue.clone(),
            instance: gpu.instance.clone(),
            enabled: gpu.hwrt,
            last_camera: None,
            samples: 0,
            gpu: None,
            transfer_gate: None,
            provider: gpu.provider,
            enhancement: None,
            parked: None,
            switch_started: None,
            enhancement_document: None,
            enhancement_failure: None,
            trace: None,
            detached: None,
            dirty: Default::default(),
            presenter,
            surface,
            config,
            preview,
            outline: outline::Outline::new(layer),
            depth,
            meshes: vec![],
        })
    }
    pub fn sync_enhancement(&mut self, world: &mut bevy_ecs::world::World, id: u64) {
        let Some(provider) = &self.provider else {
            return;
        };
        let settings = world.get_resource_or_insert_with(|| Enhancement {
            requested: provider.start_enabled,
            failure: None,
        });
        if self.enhancement_document != Some(id) {
            // 场景切换即使尺寸未变也不能沿用旧文档的神经历史。
            // 设备绑定的图可跨文档复用，历史与呈现结果必须失效。保留唯一所有者，
            // 不能在上一份准备任务尚未释放 volk 表时启动第二个会话。
            if let Some(mut pass) = self.enhancement.take() {
                pass.suspend();
                self.parked = Some(pass);
            }
            self.switch_started = None;
            self.enhancement_failure = None;
            self.enhancement_document = Some(id);
        }
        let active = settings.requested && self.enabled && self.trace.is_some();
        if active != self.enhancement.is_some() {
            self.switch_started = Some(std::time::Instant::now());
            if active {
                self.enhancement = Some(self.parked.take().unwrap_or_else(|| {
                    let mut pass = (provider.create)();
                    let window = Arc::downgrade(&self.window);
                    pass.set_waker(Arc::new(move || {
                        if let Some(w) = window.upgrade() {
                            w.request_redraw();
                        }
                    }));
                    pass
                }));
            } else if let Some(mut pass) = self.enhancement.take() {
                pass.suspend();
                self.parked = Some(pass);
            }
            self.samples = 0;
        }
        if let Some(panel) = self.panel.as_mut() {
            let status = settings.failure.clone().unwrap_or_else(|| {
                Arc::from(if !settings.requested {
                    "启用逐帧神经渲染"
                } else if !active {
                    "等待光追"
                } else if self.enhancement.as_ref().and_then(|p| p.output()).is_some() {
                    "已输出"
                } else {
                    self.enhancement
                        .as_ref()
                        .and_then(|pass| pass.preparation_status())
                        .unwrap_or("等待增强输出")
                })
            });
            panel.enhancement = Some(EnhancementSnapshot {
                label: provider.label,
                requested: settings.requested,
                status,
                failed: settings.failure.is_some(),
            });
        }
    }
    /// 冒烟测试走和面板一样的命令路径，不能把已申请当成已输出。
    pub fn smoke_enhancement(
        &mut self,
        world: &mut bevy_ecs::world::World,
        frame: u32,
    ) -> Result<()> {
        let requested = world
            .get_resource::<Enhancement>()
            .context("没有安装帧插件")?
            .requested;
        let active = self.enhancement.is_some();
        let output = self.enhancement.as_ref().and_then(|p| p.output()).is_some();
        let probe = std::env::var("RAYWEFT_NR_INPUT_PROBE").as_deref() == Ok("1");
        let expected = frame % 2 == 1;
        anyhow::ensure!(
            requested == expected && active == expected && output == (expected && !probe),
            "帧插件状态不符: frame={frame} request={requested} active={active} output={output}"
        );
        // 仅在测试模式等待，计时包括切换后的完整 GPU 帧，不是单纯 CPU 提交。
        self.device.poll(w::PollType::wait_indefinitely())?;
        let elapsed = self
            .switch_started
            .take()
            .context("未发生预期的帧切换")?
            .elapsed();
        println!(
            "frame_switch={frame} active={active} output={output} switch_gpu_us={}",
            elapsed.as_micros()
        );
        if frame < 4 {
            self.panel.as_mut().context("没有面板")?.request_enhancement = Some(!requested);
            self.collect_enhancement(world);
        }
        Ok(())
    }
    pub fn collect_enhancement(&mut self, world: &mut bevy_ecs::world::World) {
        let Some(mut settings) = world.get_resource_mut::<Enhancement>() else {
            return;
        };
        let request = self
            .panel
            .as_mut()
            .and_then(|panel| panel.request_enhancement.take());
        if let Some(error) = self.enhancement_failure.take() {
            settings.requested = false;
            settings.failure = Some(error);
        } else if let Some(value) = request {
            settings.requested = value;
            settings.failure = None;
        } else {
            return;
        }
        // 逐帧显示后端切换不改变线性路径均值；不得废弃已完成的工作块。
        if self.shot.as_ref().is_some_and(|job| !job.settings.enhanced) {
            self.window.request_redraw();
        } else {
            self.invalidate();
        }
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
    pub fn cancel_shot(&mut self, reason: &str) {
        let Some(job) = self.shot.take() else {
            return;
        };
        eprintln!("photo_cancel={reason} progress={:?}", job.progress());
        if let Some(trace) = self.trace.as_mut() {
            job.restore(trace);
        }
        if let Some(panel) = self.panel.as_mut() {
            panel.photo.paused = false;
            panel.photo.progress = None;
            panel.photo.status = reason.into();
        }
        self.samples = 0;
        self.window.request_redraw();
    }
    pub fn set_display(&mut self, rt: bool, title: &str) -> Result<()> {
        use crate::window_group::InstanceTitle;
        anyhow::ensure!(self.shot.is_none(), "正在出图");
        anyhow::ensure!(!rt || !self.raster_only(), "单体模型没有逐节点光追绑定");
        anyhow::ensure!(!rt || self.trace.is_some(), "光追尚不可用");
        if !rt { self.park_trace()?; }
        self.enabled = rt;
        self.invalidate();
        let mode = if rt { "RT" } else { "Preview" };
        self.window.set_instance_title(&format!("{title} · {mode}"));
        Ok(())
    }
    pub fn invalidate(&mut self) {
        self.cancel_shot("场景或画幅改变，已取消出图");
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
        drop(self.enhancement.take());
        drop(self.parked.take());
        drop(self.trace.take());
        drop(self.detached.take());
        if log {
            println!("scene_dropped={:?}", start.elapsed());
        }
        drop((
            self.panel.take(),
            self.presenter,
            self.outline,
            self.preview,
            self.depth,
            self.meshes,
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
        drop(self.pipelines);
        drop(self.queue);
        drop(self.device);
        if log {
            println!("device_dropped={:?}", start.elapsed());
        }
    }
    pub fn settled(&self) -> bool {
        if self.shot.is_some() {
            return self.panel.as_ref().is_some_and(|p| p.photo.paused);
        }
        self.samples >= 128
            && !self
                .enhancement
                .as_ref()
                .is_some_and(|pass| pass.completed())
    }
    pub fn preparing_enhancement(&self) -> bool {
        self.enhancement.as_ref().is_some_and(|p| p.pending())
    }
    // 不因失焦或被其它窗口盖住而释放，避免两个可见视图来回切换时反复分配。
    fn park_trace(&mut self) -> Result<()> {
        if self.shot.is_some() { return Ok(()); }
        if let Some(trace) = self.trace.as_mut().or(self.detached.as_mut()) {
            trace.park_targets()?;
            self.samples = 0;
            if let Some(pass) = &mut self.enhancement { pass.suspend(); }
        }
        Ok(())
    }
    pub fn resize(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 || self.window.is_minimized() == Some(true) {
            self.outline.release();
            if let Err(err) = self.park_trace() { eprintln!("释放最小化窗口的帧资源失败：{err:#}"); }
            return;
        }
        if size.width != self.config.width || size.height != self.config.height {
            // 开始积分后工作画幅已冻结，交换链缩放无需丢弃样本。
            if self.shot.is_none() {
                self.invalidate();
            }
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device, &self.config);
            self.depth = Preview::depth(&self.device, extent(&self.config));
        }
        self.window.request_redraw();
    }
    pub fn texture(&mut self, id: usize, img: &rayweft_view::preview::Albedo) -> Result<()> {
        let (w, h) = img.dimensions();
        if let Some(mesh) = self.meshes.last_mut()
            && w.max(h) <= self.device.limits().max_texture_dimension_2d
        {
            mesh.textures
                .insert(id, self.preview.albedo(&self.device, &self.queue, img)?);
            self.outline.textures_changed();
            self.window.request_redraw();
        }
        Ok(())
    }
    pub(super) fn sync_light(
        &mut self,
        w: &mut bevy_ecs::world::World,
        id: bevy_ecs::entity::Entity,
    ) -> Result<(bool, Option<String>)> {
        publish_light(
            self.trace.as_deref_mut(),
            self.detached.as_deref_mut(),
            w,
            |trace, world| trace.sync_light(world, id),
            rayweft_view::materials::rebind,
        )
    }

    /// 未就绪时只记变更句柄，异步管线完成后始终读取最新世界矩阵。
    pub(super) fn sync_branch(
        &mut self,
        w: &mut bevy_ecs::world::World,
        ids: &[bevy_ecs::entity::Entity],
        present: bool,
        native: bool,
    ) -> Result<(usize, bool)> {
        let mut rebuilt = false;
        if let Some(trace) = self.trace.as_mut().or(self.detached.as_mut()) {
            if native {
                rebuilt = trace.sync_presence(w, ids, present)?;
            } else {
                let lights = ids
                    .iter()
                    .copied()
                    .filter(|&id| {
                        w.get::<rayweft_view::trace::RigLight>(id).is_some()
                            || w.get::<rayweft_view::light_rig::Photometry>(id).is_some()
                    })
                    .collect::<Vec<_>>();
                if !lights.is_empty() {
                    rebuilt = trace.sync_presence(w, &lights, present)?;
                }
            }
            if rebuilt && let Err(err) = rayweft_view::materials::rebind(w, trace) {
                eprintln!("分支已更新，材质恢复失败 {err:#}");
            }
        }
        let pending = native && self.trace.is_none();
        for mesh in &self.meshes {
            mesh.update_instances(&self.queue, w, ids, |id, moved| {
                self.outline.moved(id);
                if (!native || (pending && present)) && moved {
                    self.dirty.insert(id);
                } else {
                    self.dirty.remove(&id);
                }
            });
        }
        if !native {
            self.reconcile_model();
        }
        Ok((ids.len(), rebuilt))
    }
    pub fn sync_nodes(
        &mut self,
        w: &bevy_ecs::world::World,
        ids: &[bevy_ecs::entity::Entity],
        native: bool,
    ) -> Result<(usize, bool)> {
        anyhow::ensure!(!self.meshes.is_empty(), "文档没有光栅快照");
        let mut lights = Vec::new();
        let mut unbound = 0;
        for &id in ids {
            let node = w
                .get::<rayweft_view::scene::Node>(id)
                .context("失效的变换实体")?;
            if self.trace.is_none()
                && self.detached.is_none()
                && let Some(light) = w.get::<rayweft_view::light_rig::Photometry>(id)
            {
                light.validate_pose(node.global)?;
                unbound += 1;
            }
            if !native && w.get::<rayweft_view::trace::RigLight>(id).is_some() {
                lights.push(id);
            }
        }
        let trace = self.trace.as_mut().or(self.detached.as_mut());
        let status = match trace {
            Some(t) if native => t.sync_transforms(w, ids)?,
            Some(t) if !lights.is_empty() => t.sync_transforms(w, &lights)?,
            _ => (0, false),
        };
        let pending = native && self.trace.is_none();
        let mut count = 0;
        for mesh in &self.meshes {
            count += mesh.update_instances(&self.queue, w, ids, |id, moved| {
                self.outline.moved(id);
                if pending || !native {
                    if moved {
                        self.dirty.insert(id);
                    } else {
                        self.dirty.remove(&id);
                    }
                }
            });
        }
        // 单体模型没有逐实例绑定。隔离旧管线（包括出图入口），撤销回原姿态时恢复。
        if !native {
            self.reconcile_model();
        }
        Ok((
            if native {
                status.0.max(count)
            } else {
                status.0 + count
            } + unbound,
            status.1,
        ))
    }
    pub fn reconcile_model(&mut self) {
        if !self.dirty.is_empty() {
            if self.trace.is_some() {
                self.detached = self.trace.take();
            }
        } else if self.detached.is_some() {
            self.trace = self.detached.take();
        }
    }
    pub fn raster_only(&self) -> bool {
        self.detached.is_some()
    }
    pub fn attach_scene(
        &mut self,
        mut t: Box<Trace>,
        w: &bevy_ecs::world::World,
        native: bool,
    ) -> Result<()> {
        if native && !self.dirty.is_empty() {
            t.sync_transforms(w, &self.dirty.iter().copied().collect::<Vec<_>>())?;
            self.dirty.clear();
        }
        self.trace = Some(t);
        self.reconcile_model();
        if !self.enabled || self.window.is_minimized() == Some(true) { self.park_trace()?; }
        Ok(())
    }
    pub fn prepare_mesh(&self, data: &RasterData) -> Result<Mesh> {
        Mesh::from_snapshot(&self.device, data)
    }
    pub fn install_mesh(&mut self, mesh: Mesh, append: bool) {
        if !append {
            self.meshes.clear();
        }
        self.outline.reset();
        self.meshes.push(mesh);
        self.dirty.clear();
        self.window.request_redraw();
    }
    pub fn outline_bytes(&self) -> u64 { self.outline.bytes() }
    pub(super) fn sync_selection(
        &mut self,
        document: u64,
        trees: &rayweft_view::hierarchy::Trees,
        world: &mut bevy_ecs::world::World,
    ) {
        let Some(panel) = &self.panel else {
            return;
        };
        if !panel.tools.selection.enabled() || self.shot.is_some() {
            self.outline.release();
            return;
        }
        let roots = panel.transform.outline_roots(trees.selected(world));
        self.outline
            .sync(document, trees, world, roots, &self.meshes);
    }
    // 只在呈现目标合成，面板与手柄还会覆盖在笔触上。摄影输出可能使用另外的相机。
    fn selection_scene(&self, camera: Orbit) -> Option<outline::Style> {
        let style = self.panel.as_ref()?.tools.selection;
        if self.shot.is_some() || !self.outline.active(style) {
            return None;
        }
        if self.enabled && self.trace.is_some() && self.last_camera != Some(camera) {
            return None;
        }
        Some(style)
    }
    fn paint_selection(
        &mut self,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
        camera: Orbit,
        style: outline::Style,
    ) {
        let scene = outline::Scene {
            pipelines: &self.pipelines,
            queue: &self.queue,
            preview: &self.preview,
            meshes: &self.meshes,
            format: self.config.format,
            size: [self.config.width, self.config.height],
            camera,
            style,
        };
        self.outline.draw(scene, encoder, color);
    }

    /// 仅用户请求截图时，使用与窗口相同的渲染通道重画至可读纹理。
    pub fn capture(&mut self, camera: &Orbit) -> Result<image::RgbaImage> {
        self.capture_frame(camera, None)
    }
    pub fn capture_frame(
        &mut self,
        camera: &Orbit,
        ui: Option<(Option<&rayweft_view::environment::Lighting>, bool)>,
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
            anyhow::ensure!(!trace.parked(), "请恢复视口并等待光追首帧");
            anyhow::ensure!(self.presenter.has_frame(), "wait for first RT frame");
            self.presenter.draw(
                &self.device,
                &mut encoder,
                self.enhancement
                    .as_ref()
                    .and_then(|p| p.output())
                    .unwrap_or(&trace.core.targets.out),
                self.shot.as_ref().map_or(size.width, |job| job.size[0]),
                &color,
            );
        } else {
            self.preview.update_camera(
                &self.queue,
                camera.matrix(size.width as f32 / size.height as f32),
            );
            self.preview
                .draw_all(&mut encoder, &color, &self.depth, &self.meshes);
        }
        if ui.is_some()
            && let Some(style) = self.selection_scene(*camera)
        {
            self.paint_selection(&mut encoder, &color, *camera, style);
        }
        if let Some((sky, inspector)) = ui
            && let Some(panel) = &mut self.panel
        {
            self.queue.submit([encoder.finish()]);
            panel.tools.frame_args = Some((*camera, [size.width, size.height]));
            panel.paint(
                &self.window,
                &self.device,
                &self.queue,
                &color,
                sky,
                inspector && self.trace.is_some(),
                None,
            );
            encoder = self.device.create_command_encoder(&Default::default());
        }
        crate::export::readback(&self.device, &self.queue, encoder, &target)
    }
    fn acquire(&mut self) -> Result<Option<w::SurfaceTexture>> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 || self.window.is_minimized() == Some(true) {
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
            panel.paint(&self.window, &self.device, &self.queue, &color, None, false, None);
        }
        self.window.pre_present_notify();
        self.queue.present(frame);
        Ok(())
    }
    pub fn present(
        &mut self,
        camera: &Orbit,
        sky: Option<&rayweft_view::environment::Lighting>,
        inspector: bool,
    ) -> Result<bool> {
        if self
            .shot
            .as_ref()
            .is_some_and(|_| !self.enabled || self.trace.is_none())
        {
            self.cancel_shot("光追状态改变，已取消出图");
        }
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
        if self.meshes.is_empty() {
            return Ok(false);
        }
        let color = frame.texture.create_view(&Default::default());
        if self.last_camera != Some(*camera) {
            self.samples = 0;
            self.last_camera = Some(*camera);
        }
        let selection = self.selection_scene(*camera);
        let settled = self.settled();
        if settled && let Some(job) = self.shot.as_mut() {
            job.tick(true);
        }
        if let Some(trace) = self.trace.as_mut().filter(|_| self.enabled) {
            let (pose, dim) = self
                .shot
                .as_ref()
                .map(|job| (job.camera, job.size))
                .unwrap_or((*camera, [self.config.width, self.config.height]));
            let width = dim[0];
            trace.update(pose, dim)?;
            let training = match self
                .shot
                .as_mut()
                .filter(|_| !settled)
                .map(|job| job.prepare_tile(trace))
            {
                Some(Err(e)) => {
                    self.cancel_shot(&format!("分块准备失败：{e:#}"));
                    return Ok(false);
                }
                Some(Ok(crate::photography::Preparation::Training)) => true,
                _ => false,
            };
            let presenter = &mut self.presenter;
            if settled || training {
                // 窗口遮挡恢复或仅有面板变化时复用最后的 GPU 输出，禁止继续注入随机样本。
                let mut encoder = self.device.create_command_encoder(&Default::default());
                presenter.draw(
                    &self.device,
                    &mut encoder,
                    self.enhancement
                        .as_ref()
                        .and_then(|p| p.output())
                        .filter(|buf| {
                            !training && buf.size() == u64::from(dim[0]) * u64::from(dim[1]) * 4
                        })
                        .unwrap_or(&trace.core.targets.out),
                    width,
                    &color,
                );
                self.queue.submit([encoder.finish()]);
            } else {
                let mut failure = None;
                if let Some(pass) = self.enhancement.as_mut()
                    && let Err(err) = pass.prepare(&self.pipelines, dim)
                {
                    failure = Some(err);
                }
                let preparing = self.enhancement.as_ref().is_some_and(|p| p.pending());
                let mut enhanced = None;
                let mut sampled = false;
                if let Some(job) = self.shot.as_mut() {
                    job.begin_tick(
                        job.settings.enhanced && preparing && self.enhancement.is_some(),
                    );
                }
                let film_origin = self
                    .shot
                    .as_ref()
                    .and_then(|job| job.tiles.as_ref())
                    .map(|tiles| tiles.origin())
                    .transpose()?
                    .unwrap_or([0; 2]);
                trace.core.render_with_inputs(1, None, |encoder, frame| {
                    if let Some(job) = self.shot.as_ref()
                        && let Some(film) = job.film.as_ref()
                        && job.size == frame.size
                        && frame.trace_size == frame.size
                        && let Some((px, direct)) = frame.film
                    {
                        film.encode(&self.device, encoder, job.done, px, direct);
                        sampled = true;
                    }
                    if !preparing
                        && failure.is_none()
                        && let Some(pass) = self.enhancement.as_mut()
                    {
                        failure = pass
                            .encode(
                                &self.device,
                                &self.queue,
                                encoder,
                                Sources {
                                    radiance: frame.radiance,
                                    motion: frame.motion,
                                    auto_exposure: frame.auto_exposure,
                                    trace_size: frame.trace_size,
                                    film_origin,
                                    exposure: frame.exposure,
                                    automatic: frame.automatic,
                                },
                                frame.reset,
                            )
                            .err();
                        if failure.is_none() {
                            return;
                        }
                    }
                    presenter.draw(&self.device, encoder, frame.display, width, &color);
                });
                if !preparing
                    && failure.is_none()
                    && let Some(pass) = self.enhancement.as_mut()
                {
                    let output = match pass.submit(&self.device, &self.queue) {
                        Ok(buffer) => {
                            enhanced = buffer.cloned();
                            buffer.unwrap_or(&trace.core.targets.out)
                        }
                        Err(err) => {
                            failure = Some(err);
                            &trace.core.targets.out
                        }
                    };
                    let mut encoder = self.device.create_command_encoder(&Default::default());
                    presenter.draw(&self.device, &mut encoder, output, width, &color);
                    self.queue.submit([encoder.finish()]);
                }
                if let Some(err) = failure {
                    eprintln!("frame_provider_disabled={err:#}");
                    self.enhancement_failure = Some(Arc::from(format!("{err:#}")));
                    self.enhancement = None;
                }
                self.samples += 1;
                if let Some(job) = self.shot.as_mut()
                    && !(job.settings.enhanced && preparing && self.enhancement.is_some())
                {
                    if job.settings.enhanced {
                        sampled = enhanced.is_some();
                    }
                    job.done += u32::from(sampled);
                    job.tick(false);
                    if let Some(p) = self.panel.as_mut() {
                        p.photo.progress = Some(job.progress());
                    }
                    if !sampled || job.finished() {
                        let mut job = self.shot.take().unwrap();
                        self.samples = 0;
                        let result = if sampled {
                            job.save(trace, enhanced.as_ref()).and_then(|s| match s {
                                Some(s) => job.advance(trace).map(|more| (s, more)),
                                None => Ok((String::new(), true)),
                            })
                        } else {
                            Err(anyhow::anyhow!(if job.settings.enhanced {
                                "未收到本帧增强输出，请先启用并检查增强插件"
                            } else {
                                "需要原生追踪分辨率"
                            }))
                        };
                        let (msg, more) =
                            result.unwrap_or_else(|e| (format!("出图失败：{e}"), false));
                        if !msg.is_empty() {
                            println!("photo={msg}");
                        }
                        if let Some(p) = self.panel.as_mut() {
                            p.photo.progress = more.then(|| job.progress());
                            p.photo.sequence = job.sequence();
                            p.photo.status = msg;
                            p.photo.paused = false;
                        }
                        if more {
                            self.shot = Some(job);
                        } else {
                            job.restore(trace);
                        }
                        self.window.request_redraw();
                    }
                }
            }
            if let Some(style) = selection {
                let mut encoder = self.device.create_command_encoder(&Default::default());
                self.paint_selection(&mut encoder, &color, *camera, style);
                self.queue.submit([encoder.finish()]);
            }
        } else {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.preview.update_camera(
                &self.queue,
                camera.matrix(self.config.width as f32 / self.config.height as f32),
            );
            self.preview
                .draw_all(&mut encoder, &color, &self.depth, &self.meshes);
            if let Some(style) = selection {
                self.paint_selection(&mut encoder, &color, *camera, style);
            }
            self.queue.submit([encoder.finish()]);
        }
        use rayweft_status_overlay::Activity;
        let activity = if !self.enabled || self.trace.is_none() {
            Activity::OnDemand
        } else if self.settled() {
            Activity::Settled
        } else {
            Activity::Continuous
        };
        if let Some(panel) = &mut self.panel {
            panel.tools.hdr_ready = self.enabled && self.trace.is_some();
            panel.tools.frame_args = Some((*camera, [self.config.width, self.config.height]));
            panel.paint(
                &self.window,
                &self.device,
                &self.queue,
                &color,
                sky,
                inspector && self.trace.is_some(),
                Some((&mut self.overlay, activity)),
            );
        }
        self.window.pre_present_notify();
        self.queue.present(frame);
        self.overlay.presented(activity);
        Ok(true)
    }
}

#[cfg(test)]
#[path = "../tests/unit/viewport.rs"]
mod tests;
