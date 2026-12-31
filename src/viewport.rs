use crate::present::Presenter;
use crate::render_session::{FrozenView, PageProgress};
use anyhow::{Context, Result, bail};
use rayweft_view::trace::Trace;
use rayweft_view::{
    camera::Orbit,
    preview::{CapLayer, Mesh, Preview, outline},
    scene::RasterData,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use threert_render::gpu::Gpu;
use wgpu::{self as w, CurrentSurfaceTexture as Frame};
use winit::window::Window;

use rayweft_render_device_api::FramePass;

/// configure 会替换交换链，初建、改尺寸和失效重建后都必须重新设置取图预算。
pub(crate) fn configure_surface(
    surface: &w::Surface<'_>,
    device: &w::Device,
    config: &w::SurfaceConfiguration,
) {
    surface.configure(device, config);
    #[cfg(windows)]
    {
        // SAFETY: 仅在当前调用内借用 HAL 的保护对象，调用安全设置接口；
        // 不保存、销毁或从外部操作 wgpu 持有的 Vulkan 资源。
        if let Some(native) = unsafe { surface.as_hal::<w::hal::api::Vulkan>() } {
            // 多个窗口共用事件线程。仅给一次取图分配约四分之一帧（按 60 Hz），
            // 超时后沿原有重绘路径继续，不影响离屏渲染或相机采样进度。
            native.set_acquire_budget(Duration::from_millis(4));
        }
    }
}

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

// 只在把控制权交回事件循环时检查。没有时间戳表示首帧、整幅发布或新任务。
fn shot_refresh_due(
    last: Option<Instant>,
    now: Instant,
    previous: Option<PageProgress>,
    current: Option<PageProgress>,
) -> bool {
    let Some(last) = last else { return true };
    // 预热刚结束就说清现在算的是哪一段，不让上一阶段的读数占着窗口。
    if matches!(previous, Some(PageProgress::Training(_)))
        && matches!(current, Some(PageProgress::Rendering { .. }))
    {
        return true;
    }
    let interval = match current {
        Some(PageProgress::Rendering { .. }) => Duration::from_millis(50),
        _ => Duration::from_millis(100),
    };
    now.duration_since(last) >= interval
}

pub struct Viewport {
    #[cfg(windows)]
    pub preparation: crate::photography::Preparation,
    pub shot: Option<crate::photography::ActiveShot>,
    scene_builder: crate::photography::SceneBuilder,
    pub session: crate::render_session::RenderSession,
    pub audit: Option<crate::result_audit::Audit>,
    pub writer: crate::photography::Writer,
    provider: Option<Arc<rayweft_render_device_api::DeviceProvider>>,
    enhancement_document: Option<u64>,
    enhancement_blocked: bool,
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
    // 无独立硬件实例的整件资产不能用屏幕裁剪伪装隐藏。独立保存此闸门，
    // 使“恢复显示”和“撤销变换”互不覆盖，所有不兼容因素解除后才恢复光追。
    unbound_mask: bool,
    pub enabled: bool,
    last_view: Option<FrozenView>,
    // 批次切换或最小化期间封版，恢复显示时仍应先画出这份结果。
    sealed_for_display: Option<u64>,
    last_progress: Option<Instant>,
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
    pub(crate) selection_style: outline::Style,
    scope: outline::Scope,
    scope_display: outline::ScopeStyle,
    ink: outline::Ink,
    depth: w::TextureView,
    meshes: Vec<Mesh>,
    caps: CapLayer,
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
        window: Arc<Window>,
        gpu: Graphics,
        overlay: rayweft_status_overlay::Overlay,
        layer: rayweft_outline::Layer,
        notify: impl Fn(crate::photography::Receipt) + Send + 'static,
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
        let audit = crate::result_audit::Audit::enable(&mut config, &surface, &gpu.adapter)?;
        let acquired = started.elapsed();
        configure_surface(&surface, device, &config);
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
            writer: crate::photography::Writer::new(notify)?,
            overlay,
            #[cfg(windows)]
            preparation: Default::default(),
            shot: None,
            scene_builder: Default::default(),
            session: Default::default(),
            audit,
            window,
            adapter: gpu.adapter.clone(),
            device: device.clone(),
            pipelines: gpu.pipelines,
            queue: gpu.queue.clone(),
            instance: gpu.instance.clone(),
            enabled: gpu.hwrt,
            last_view: None,
            sealed_for_display: None,
            last_progress: None,
            samples: 0,
            gpu: None,
            transfer_gate: None,
            provider: gpu.provider,
            enhancement: None,
            parked: None,
            switch_started: None,
            enhancement_document: None,
            enhancement_blocked: false,
            enhancement_failure: None,
            trace: None,
            detached: None,
            dirty: Default::default(),
            unbound_mask: false,
            presenter,
            surface,
            config,
            preview,
            outline: outline::Outline::new(layer),
            selection_style: outline::Style::default(),
            scope: outline::Scope::default(),
            scope_display: outline::ScopeStyle::default(),
            ink: outline::Ink::Selection,
            depth,
            meshes: vec![],
            caps: CapLayer::default(),
        })
    }
    pub fn sync_enhancement(
        &mut self,
        world: &mut bevy_ecs::world::World,
        id: u64,
        proxy: &winit::event_loop::EventLoopProxy<crate::Message>,
    ) {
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
        // 失败仍保留所要求的配置，只有显式重试或确认关闭才能解锁输出。
        self.enhancement_blocked = settings.failure.is_some();
        let active =
            settings.requested && !self.enhancement_blocked && self.enabled && self.trace.is_some();
        if active != self.enhancement.is_some() {
            self.switch_started = Some(std::time::Instant::now());
            if active {
                self.enhancement = Some(self.parked.take().unwrap_or_else(|| {
                    let mut pass = (provider.create)();
                    let wake = proxy.clone();
                    pass.set_waker(Arc::new(move || {
                        // 通过事件队列唤醒，最小化时也能收取异步准备结果。
                        let _ = wake.send_event(crate::Message::EnhancementReady);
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
            settings.requested = true;
            settings.failure = Some(error);
        } else if let Some(value) = request {
            settings.requested = value;
            settings.failure = None;
        } else {
            return;
        }
        self.cancel_shot("增强配置已变更，请重新预览");
        self.session.invalidate("profile");
        self.samples = 0;
        self.window.request_redraw();
    }
    /// 拾取只对屏幕上实际显示的当前机位生效，摄影封版可能来自别的书签。
    pub(crate) fn editable_view(&self, world: &bevy_ecs::world::World, camera: Orbit) -> bool {
        let size = self.window.inner_size();
        let Ok(view) = FrozenView::current(world, camera) else {
            return false;
        };
        self.shot.is_none()
            && self.sealed_for_display.is_none()
            && (!self.enabled
                || self.trace.is_none()
                || self
                    .session
                    .latest()
                    .is_ok_and(|r| !self.session.held() && r.matches_view(&view)))
            && (size.width, size.height) == (self.config.width, self.config.height)
            && self.last_view.as_ref() == Some(&view)
    }
    pub fn preparing_views(&self) -> bool {
        #[cfg(windows)]
        {
            self.preparation.busy()
        }
        #[cfg(not(windows))]
        {
            false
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
    #[cfg(windows)]
    pub(crate) fn cancel_preparation(&mut self, reason: &str) {
        if !self.preparation.cancel() {
            return;
        }
        // 还未交给摄影核心，不要动当前预览、分页、样本或已封版的结果。
        if let Some(panel) = self.panel.as_mut() {
            panel.photo.cancel = false;
            panel.photo.status = reason.into();
        }
        self.window.request_redraw();
    }

    pub fn cancel_shot(&mut self, reason: &str) {
        #[cfg(windows)]
        self.cancel_preparation(reason);
        let Some(mut active) = self.shot.take() else {
            return;
        };
        eprintln!("photo_cancel={reason} progress={:?}", active.job.progress());
        if active.job.panorama.is_some() {
            self.writer.clear_panorama();
        }
        active.cancel(
            &self.scene_builder,
            &mut self.session,
            self.trace.as_deref_mut().or(self.detached.as_deref_mut()),
        );
        self.sealed_for_display = None;
        self.last_progress = None;
        if let Some(panel) = self.panel.as_mut() {
            panel.photo.cancel = false;
            panel.photo.preparing = false;
            panel.photo.paused = false;
            panel.photo.progress = None;
            panel.photo.page_progress = None;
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
        if !rt {
            self.park_trace()?;
        }
        self.enabled = rt;
        self.invalidate();
        let mode = if rt { "RT" } else { "Preview" };
        self.window.set_instance_title(&format!("{title} · {mode}"));
        Ok(())
    }
    pub fn invalidate(&mut self) {
        self.cancel_shot("场景或画幅改变，已取消出图");
        self.session.invalidate("scene");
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
        // 先释放验收栅栏，再等待所有封版文件的实际写入，最后才拆设备。
        self.cancel_shot("关闭窗口");
        drop(self.scene_builder);
        drop(self.audit.take());
        drop(self.writer);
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
        drop(self.session);
        if log {
            println!("scene_dropped={:?}", start.elapsed());
        }
        drop((
            self.panel.take(),
            self.presenter,
            self.outline,
            self.scope,
            self.preview,
            self.depth,
            self.meshes,
            self.caps,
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
            return self.scene_builder.busy() || self.shot_waiting();
        }
        self.session.held()
            || self.samples >= 128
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
        if self.shot.is_some() {
            // 任务持有冻结画幅，窗口最小化仅释放呈现相关资源。
            return Ok(());
        }
        if let Some(trace) = self.trace.as_mut().or(self.detached.as_mut()) {
            trace.park_targets()?;
            if !self.session.held() {
                self.session.invalidate("parked");
                self.presenter.release();
            }
            self.samples = 0;
            if let Some(pass) = &mut self.enhancement {
                pass.suspend();
            }
        }
        Ok(())
    }
    pub fn resize(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 || self.window.is_minimized() == Some(true) {
            self.outline.release();
            self.scope.release();
            if let Err(err) = self.park_trace() {
                eprintln!("释放最小化窗口的帧资源失败：{err:#}");
            }
            return;
        }
        if size.width != self.config.width || size.height != self.config.height {
            // 开始积分后工作画幅已冻结，交换链缩放无需丢弃样本。
            if self.shot.is_none() && !self.session.held() {
                self.samples = 0;
            }
            self.config.width = size.width;
            self.config.height = size.height;
            configure_surface(&self.surface, &self.device, &self.config);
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
            self.scope.visibility_changed();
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
                self.scope.moved(id);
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
        // 裁剪框没有网格实例槽。活跃框变换会替换可见性快照，必须和网格一样唤醒视口。
        let has_clips = w.contains_resource::<rayweft_view::clipping::Visibility>();
        let mut unbound = 0;
        for &id in ids {
            let node = w
                .get::<rayweft_view::scene::Node>(id)
                .context("失效的变换实体")?;
            if has_clips && rayweft_view::transforms::clips::clip(w, id).is_some_and(|c| c.enabled)
            {
                unbound += 1;
            }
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
                self.scope.moved(id);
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
    pub(crate) fn reconcile_visibility(&mut self, w: &bevy_ecs::world::World, native: bool) {
        self.unbound_mask = !native
            && w.get_resource::<rayweft_view::clipping::Visibility>()
                .is_some_and(|v| v.hides_geometry());
        self.reconcile_model();
    }

    pub fn reconcile_model(&mut self) {
        if self.unbound_mask || !self.dirty.is_empty() {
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
        self.reconcile_visibility(w, native);
        if !self.enabled || self.window.is_minimized() == Some(true) {
            self.park_trace()?;
        }
        Ok(())
    }
    pub fn prepare_mesh(&self, data: &RasterData) -> Result<Mesh> {
        Mesh::from_snapshot(&self.device, data)
    }
    #[cfg(windows)]
    pub fn prepare_paste(
        &self,
        data: &RasterData,
        doc: &rayweft_view::scene::Document,
    ) -> Result<Mesh> {
        let mut mesh = self.prepare_mesh(data)?;
        for id in data.batches.iter().filter_map(|b| b.image) {
            if let std::collections::hash_map::Entry::Vacant(slot) = mesh.textures.entry(id) {
                let img = &doc.images[&id];
                let (w, h) = img.dimensions();
                if w.max(h) <= self.device.limits().max_texture_dimension_2d {
                    slot.insert(self.preview.albedo(&self.device, &self.queue, img)?);
                }
            }
        }
        Ok(mesh)
    }
    #[cfg(windows)]
    pub fn pasted_mesh(&self, index: usize) -> Result<Mesh> {
        Ok(self
            .meshes
            .get(index)
            .context("粘贴预览已释放")?
            .replica(&self.device))
    }
    #[cfg(windows)]
    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }
    pub fn install_mesh(&mut self, mesh: Mesh, append: bool) {
        if !append {
            self.meshes.clear();
            self.caps = CapLayer::default();
            self.unbound_mask = false;
        }
        self.outline.reset();
        self.scope.clear();
        self.meshes.push(mesh);
        self.dirty.clear();
        self.window.request_redraw();
    }
    pub fn outline_bytes(&self) -> u64 {
        self.outline.bytes()
    }
    /// 可见性属于场景；没有面板、没有选区、关闭描边时也必须同步。
    fn sync_visibility(&mut self, world: &bevy_ecs::world::World) -> Result<()> {
        let snapshot = world.get_resource::<rayweft_view::clipping::Visibility>();
        self.caps
            .sync(world, snapshot, &self.preview, &self.device, &self.queue)?;
        for mesh in &mut self.meshes {
            mesh.sync_visibility(
                &self.device,
                &self.queue,
                &self.preview,
                snapshot,
                |affected| {
                    self.outline.visibility_changed(affected);
                    self.scope.visibility_changed();
                },
            )?;
        }
        Ok(())
    }
    pub(super) fn sync_selection(
        &mut self,
        document: u64,
        trees: &rayweft_view::hierarchy::Trees,
        world: &mut bevy_ecs::world::World,
        options: crate::selection_scope::Preferences,
    ) {
        // 范围合成只依赖文档和已提交的应用选项；主面板可以尚未创建。
        self.scope_display = outline::ScopeStyle {
            frame: options.show_frame,
            fade: if options.fade {
                options.fade_amount
            } else {
                0.
            },
        };
        if self.shot.is_some() || !(self.scope_display.frame || self.scope_display.fade > 0.) {
            self.scope.clear();
        } else {
            self.scope.sync(document, trees, world, &self.meshes);
        }
        if !self.selection_style.enabled() || self.shot.is_some() {
            self.outline.release();
            return;
        }
        // 临时裁剪提示可以替换本帧的颜色和实例，但不能改变文档选集。
        if let Some(panel) = &mut self.panel {
            let editor = &mut panel.transform;
            editor.prepare_targets(trees, world);
            if let Some((ink, ids)) = editor.clip_hint(world, trees.selected(world)) {
                self.ink = ink;
                self.outline
                    .sync_instances(document, trees, world, ids, &self.meshes);
                return;
            }
        }
        self.ink = outline::Ink::Selection;
        self.outline
            .sync_document(document, trees, world, &self.meshes);
    }
    // 只在呈现目标合成，面板与手柄还会覆盖在笔触上。摄影输出可能使用另外的相机。
    fn selection_scene(&self) -> Option<outline::Style> {
        let style = outline::Style {
            ink: self.ink,
            ..self.selection_style
        };
        if self.shot.is_some() || self.session.held() || !self.outline.active(style) {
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
    // 范围框与淡化只在交互呈现时叠加；摄影、冻结结果与纯截图都不经过这里。
    fn scope_style(&self) -> Option<outline::ScopeStyle> {
        if self.shot.is_some() || self.session.held() {
            return None;
        }
        let style = self.scope_display;
        self.scope.active(style).then_some(style)
    }
    fn paint_scope(
        &mut self,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
        camera: Orbit,
        style: outline::ScopeStyle,
    ) {
        let scene = outline::FrameScene {
            pipelines: &self.pipelines,
            queue: &self.queue,
            preview: &self.preview,
            meshes: &self.meshes,
            format: self.config.format,
            size: [self.config.width, self.config.height],
            camera,
            style,
        };
        self.scope.draw(scene, encoder, color);
    }

    /// 仅用户请求截图时，使用与窗口相同的渲染通道重画至可读纹理。
    pub fn capture(
        &mut self,
        camera: &Orbit,
        world: &bevy_ecs::world::World,
    ) -> Result<image::RgbaImage> {
        self.capture_frame(camera, world, None)
    }
    pub fn capture_frame(
        &mut self,
        camera: &Orbit,
        world: &bevy_ecs::world::World,
        material_inspector: Option<bool>,
    ) -> Result<image::RgbaImage> {
        self.sync_visibility(world)?;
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
        if self.trace.is_some() && self.enabled {
            let result = self.session.latest()?;
            // 摄影任务和封版总是显示自己的取景。交互截图不能把新轮廓叠在上一帧。
            anyhow::ensure!(
                self.shot.is_some()
                    || self.session.held()
                    || result.matches_view(&FrozenView::current(world, *camera)?),
                "取景或裁剪已更改，等待对应的光追帧后再截图"
            );
            self.presenter
                .draw(&self.device, &mut encoder, result, &color);
        } else {
            self.preview.update_camera(
                &self.queue,
                camera.matrix(size.width as f32 / size.height as f32),
            );
            self.preview.draw_scene(
                &mut encoder,
                &color,
                &self.depth,
                &self.meshes,
                self.caps.mesh(),
            );
        }
        // 带界面的自动化截图与主窗口使用相同的合成顺序，纯图和出图不叠加。
        if material_inspector.is_some() {
            if let Some(style) = self.scope_style() {
                self.paint_scope(&mut encoder, &color, *camera, style);
            }
            if let Some(style) = self.selection_scene() {
                self.paint_selection(&mut encoder, &color, *camera, style);
            }
        }
        if let Some(inspector) = material_inspector
            && let Some(panel) = &mut self.panel
        {
            self.queue.submit([encoder.finish()]);
            panel.tools.frame_args = Some((*camera, [size.width, size.height]));
            panel.paint(
                &self.window,
                crate::panel::PaintTarget {
                    device: &self.device,
                    queue: &self.queue,
                    color: &color,
                    load: w::LoadOp::Load,
                },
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
                configure_surface(&self.surface, &self.device, &self.config);
                self.window.request_redraw();
                Ok(None)
            }
            Frame::Validation => bail!("surface validation failed"),
        }
    }
    fn clear_pending(encoder: &mut w::CommandEncoder, color: &w::TextureView) {
        let _pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("等待首个可显示版本"),
            color_attachments: &[Some(w::RenderPassColorAttachment {
                view: color,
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

    pub fn present_loading(&mut self) -> Result<()> {
        if self.panel.is_none() {
            return Ok(());
        }
        let Some(frame) = self.acquire()? else {
            return Ok(());
        };
        let color = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        Self::clear_pending(&mut encoder, &color);
        self.queue.submit([encoder.finish()]);
        if let Some(panel) = &mut self.panel {
            panel.paint(
                &self.window,
                crate::panel::PaintTarget {
                    device: &self.device,
                    queue: &self.queue,
                    color: &color,
                    load: w::LoadOp::Load,
                },
                false,
                None,
            );
        }
        self.window.pre_present_notify();
        self.queue.present(frame);
        Ok(())
    }

    // 只有出图消费者的显式等待才能挂起任务，窗口可见性只影响显示。
    fn shot_waiting(&self) -> bool {
        self.writer.full()
            || self.panel.as_ref().is_some_and(|p| p.photo.paused)
            || self
                .enhancement
                .as_ref()
                .is_some_and(|p| p.pending() && !p.completed())
    }

    // 在提交之间判定就绪，片尾也检查一次，避免进入背压后仍轮询。
    pub fn shot_ready(
        &mut self,
        proxy: &winit::event_loop::EventLoopProxy<crate::Message>,
    ) -> bool {
        if self.shot.is_none() {
            return false;
        }
        if self
            .panel
            .as_mut()
            .is_some_and(|p| std::mem::take(&mut p.photo.cancel))
        {
            self.cancel_shot("已取消出图");
            return false;
        }
        if !self.enabled || self.trace.is_none() {
            self.cancel_shot("光追状态改变，已取消出图");
            return false;
        }
        if self.shot_waiting() {
            let job = &mut self.shot.as_mut().expect("当前出图任务").job;
            job.tick(true);
            // 暂停时也同步最后一次真实进度，不让节流留下过期读数。
            self.sync_shot_progress();
            self.last_progress = None;
            return false;
        }
        // 仅实窗审计需要在指定版本等待读回；普通任务从不等待窗口。
        if let Some(audit) = &self.audit
            && self.session.latest().is_ok_and(|r| audit.needs_present(r))
        {
            self.window.request_redraw();
            return false;
        }
        let active = self.shot.as_ref().expect("当前出图任务");
        if !active.preparing() {
            return true;
        }
        let editor = self.trace.as_deref().expect("光追已就绪");
        let proxy = proxy.clone();
        match self.scene_builder.prepare(active, editor, move |built| {
            let _ = proxy.send_event(crate::Message::PhotoReady(built));
        }) {
            Ok(ready) => ready,
            Err(err) => {
                self.cancel_shot(&format!("摄影准备失败：{err:#}"));
                false
            }
        }
    }

    pub fn scene_built(&mut self, built: crate::photography::Built) {
        match self.scene_builder.accept(self.shot.as_mut(), built) {
            Ok(Some(stats)) => {
                if let Some(panel) = &mut self.panel {
                    panel.photo.preparing = false;
                    panel.photo.open_cuts += stats.open_transmission_instances;
                }
                self.last_progress = None;
            }
            Ok(None) => {}
            Err(err) => self.cancel_shot(&format!("摄影建场失败：{err:#}")),
        }
        // 迟到结果也会释放后台传输门，补上准备期间可能跳过的呈现。
        self.window.request_redraw();
    }

    // 在已有重绘中也取最新值：系统可以把多个请求合成一次呈现。
    fn sync_shot_progress(&mut self) {
        if let (Some(panel), Some(active)) = (&mut self.panel, &self.shot) {
            panel.photo.preparing = active.preparing();
            panel.photo.progress = Some(active.job.progress());
            panel.photo.page_progress = self.session.page_progress();
        }
    }

    pub fn flush_shot_progress(&mut self) {
        let Some(job) = self.shot.as_ref().map(|a| &a.job) else {
            return;
        };
        let now = Instant::now();
        let previous = self.panel.as_ref().and_then(|p| p.photo.page_progress);
        let current = self.session.page_progress();
        if !shot_refresh_due(self.last_progress, now, previous, current) {
            return;
        }
        self.last_progress = Some(now);
        if let Some(panel) = &mut self.panel {
            panel.photo.progress = Some(job.progress());
            panel.photo.page_progress = current;
        }
        self.window.request_redraw();
    }

    pub fn advance_shot(&mut self, document: u64, world: &mut bevy_ecs::world::World) {
        let view = self
            .shot
            .as_ref()
            .expect("已就绪的出图任务")
            .job
            .request
            .plan
            .view
            .clone();
        if let Err(err) = self.render_next(document, &view, world) {
            self.render_failed(&err);
        }
    }

    fn render_failed(&mut self, err: &anyhow::Error) {
        let failure = format!("渲染失败：{err:#}");
        eprintln!("{failure}");
        self.cancel_shot(&failure);
        if self.enhancement.take().is_some() {
            self.enhancement_failure = Some(Arc::from(failure));
            self.samples = 0;
        }
        self.window.request_redraw();
    }

    fn render_next(
        &mut self,
        document: u64,
        view: &FrozenView,
        world: &mut bevy_ecs::world::World,
    ) -> Result<()> {
        let editor = self.trace.as_deref_mut().context("未准备场景")?;
        let (mut shot, trace) = match &mut self.shot {
            Some(active) => {
                let (job, trace) = active.split(editor)?;
                (Some(job), trace)
            }
            None => (None, editor),
        };
        let dim = shot
            .as_ref()
            .map_or([self.config.width, self.config.height], |job| {
                job.request.plan.size
            });
        let paging = shot.as_ref().and_then(|j| j.request.mode());
        let pose = match shot.as_ref() {
            Some(job) => job.request.plan.capture_camera()?,
            None => view.camera,
        };
        if paging.is_some() {
            if !self.session.paging() {
                trace.update(pose, crate::render_session::pilot_size(dim))?;
            }
        } else {
            if shot.as_ref().is_some_and(|job| job.done == 0) {
                anyhow::ensure!(trace.core.g.view_fits(dim[0], dim[1]), "设备不支持这个画幅");
            }
            trace.update(pose, dim)?;
        }
        if view.sync(trace)? {
            // 真实摄影已在独立世界建好几何并重放过冻结材质，禁止串用编辑器材质书。
            anyhow::ensure!(
                view.physical.is_none() && view.world == world.id(),
                "光追场景和机位不同步"
            );
            rayweft_view::materials::rebind_document(world, trace)?;
        }
        if let Some(pass) = self.enhancement.as_mut() {
            let work = crate::render_session::pass_size(pass.as_ref(), dim, paging.is_some())?;
            pass.prepare(&self.pipelines, work)?;
        }
        let waiting = self.enhancement.as_ref().is_some_and(|pass| pass.pending());
        if waiting && let Some(job) = shot.as_mut() {
            // 仅重绘已发布的版本；等待过程既不采样也不占时间预算。
            job.tick(true);
            return Ok(());
        }
        use crate::render_session::DisplayState;
        let active = self.enhancement.as_mut().filter(|_| !waiting);
        let state = if self.enhancement_blocked {
            DisplayState::Failed
        } else if waiting {
            DisplayState::Preparing
        } else if active.as_ref().is_some_and(|p| p.input_only()) {
            DisplayState::InputProbe
        } else {
            DisplayState::Ready
        };
        if let Some(job) = shot {
            let Some(next) = job.submit(&mut self.session, trace, state, active)? else {
                return Ok(());
            };
            let finished = job.finished();
            if next == 1 || paging.is_some() || finished {
                self.last_progress = None;
            }
            if finished {
                let result = self.session.finish(&mut trace.core, job.request.id)?;
                self.sealed_for_display = Some(result.stamp.version);
                let mut finished = self.shot.take().expect("当前出图任务");
                let gate = self.audit.as_mut().map(|a| a.delay());
                let saved = self.writer.photo(document, &finished.job, result, gate);
                if saved.is_err() && finished.job.panorama.is_some() {
                    self.writer.clear_panorama();
                }
                let more = saved.is_ok() && finished.advance();
                let job = &finished.job;
                let failed = saved.is_err();
                let message = match saved {
                    Ok(()) => format!("版本 {} 已封版，正在后台写入", result.stamp.version),
                    Err(err) => format!("版本 {} 无法开始写入：{err:#}", result.stamp.version),
                };
                if let Some(panel) = self.panel.as_mut() {
                    panel.photo.written(message, failed);
                    panel.photo.status.clear();
                    panel.photo.progress = more.then(|| job.progress());
                    panel.photo.page_progress = None;
                    panel.photo.sequence = job.sequence();
                    panel.photo.paused = false;
                    panel.photo.preparing = more && finished.preparing();
                }
                if more {
                    self.shot = Some(finished);
                }
                // 终版可能没有下一份任务，不能依赖时间片末的进度通知。
                self.window.request_redraw();
            }
        } else {
            let provider = active
                .as_ref()
                .filter(|_| state == DisplayState::Ready)
                .and_then(|_| self.provider.as_ref().map(|p| p.label));
            let plan = self
                .session
                .plan(&trace.core, view.clone(), dim, provider)?;
            let request = crate::render_session::Request::interactive(plan);
            self.session
                .advance(&mut trace.core, &request, 0, state, active)?;
        }
        self.samples = self.session.latest()?.stamp.accumulated;
        Ok(())
    }

    pub fn present(
        &mut self,
        document: u64,
        world: &mut bevy_ecs::world::World,
        camera: &Orbit,
        inspector: bool,
    ) -> Result<bool> {
        self.sync_visibility(world)?;
        // 只在后台建场时竞争；不能拿着交换链帧等待另一个线程的提交。
        let gate = self
            .transfer_gate
            .clone()
            .filter(|_| self.trace.is_none() || self.scene_builder.busy());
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
        let view = FrozenView::current(world, *camera)?;
        let moved = self.last_view.as_ref() != Some(&view);
        let sealed = self.sealed_for_display.is_some_and(|version| {
            self.session
                .latest()
                .is_ok_and(|r| r.stamp.version == version)
        });
        if moved && self.shot.is_none() && !sealed {
            self.samples = 0;
        }
        let selection = self.selection_scene();
        let scope = self.scope_style();
        let mut waiting_for_result = false;
        let requested = self.shot.as_ref().map(|a| a.job.request.id);
        if self.enabled && self.trace.is_some() {
            // 交换链只驱动交互预览。出图已经在事件循环推进，重绘时读取完整版本。
            if self.shot.is_none()
                && !sealed
                && (moved || !self.settled())
                && let Err(err) = self.render_next(document, &view, world)
            {
                if self.enhancement.is_none() {
                    return Err(err);
                }
                self.render_failed(&err);
                return Ok(false);
            }
            let result = self.session.latest()?;
            // 批次前一张只以自己的封版身份呈现一次，之后等待新机位首版。
            waiting_for_result = !sealed && requested.is_some_and(|task| task != result.stamp.task);
            let mut encoder = self.device.create_command_encoder(&Default::default());
            if waiting_for_result {
                Self::clear_pending(&mut encoder, &color);
                self.queue.submit([encoder.finish()]);
            } else {
                self.presenter
                    .draw(&self.device, &mut encoder, result, &color);
                if let Some(audit) = &mut self.audit {
                    audit.submit(&self.device, &self.queue, encoder, &frame.texture, result)?;
                } else {
                    self.queue.submit([encoder.finish()]);
                }
            }
            // 淡化垫在选区描边下面，选区提示不被范围框压暗。
            if !waiting_for_result && (scope.is_some() || selection.is_some()) {
                let mut encoder = self.device.create_command_encoder(&Default::default());
                if let Some(style) = scope {
                    self.paint_scope(&mut encoder, &color, *camera, style);
                }
                if let Some(style) = selection {
                    self.paint_selection(&mut encoder, &color, *camera, style);
                }
                self.queue.submit([encoder.finish()]);
            }
        } else {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.preview.update_camera(
                &self.queue,
                camera.matrix(self.config.width as f32 / self.config.height as f32),
            );
            self.preview.draw_scene(
                &mut encoder,
                &color,
                &self.depth,
                &self.meshes,
                self.caps.mesh(),
            );
            if let Some(style) = scope {
                self.paint_scope(&mut encoder, &color, *camera, style);
            }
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
        self.sync_shot_progress();
        if let Some(panel) = &mut self.panel {
            let shown = self
                .session
                .latest()
                .ok()
                .filter(|_| self.enabled && self.trace.is_some() && !waiting_for_result);
            panel.photo.notice = if waiting_for_result {
                Some("等待当前任务的第一份成片")
            } else if self.writer.full() {
                Some("前两张成片正在写入")
            } else {
                shown.map_or(Some("光栅预览 · 非光追成片"), |r| {
                    r.state.notice()
                })
            };
            panel.photo.displayed = shown
                .filter(|r| r.state == crate::render_session::DisplayState::Ready)
                .map(|r| r.stamp);
            panel.photo.display_only = shown.is_some_and(|r| !r.has_hdr());
            panel.photo.ready = panel.photo.displayed.is_some()
                && self.shot.is_none()
                && !self.writer.full()
                && !self.enhancement.as_ref().is_some_and(|p| p.pending());
            panel.tools.hdr_ready = panel.photo.ready && !panel.photo.display_only;
            panel.tools.frame_args = Some((*camera, [self.config.width, self.config.height]));
            panel.paint(
                &self.window,
                crate::panel::PaintTarget {
                    device: &self.device,
                    queue: &self.queue,
                    color: &color,
                    load: w::LoadOp::Load,
                },
                inspector && self.trace.is_some(),
                Some((&mut self.overlay, activity)),
            );
        }
        // 只记录活动视口的取景，不能用批次中的最后一个书签覆盖活动相机。
        if self.shot.is_none() && !sealed {
            self.last_view = Some(view);
        }
        self.window.pre_present_notify();
        self.queue.present(frame);
        self.sealed_for_display = None;
        self.overlay.presented(activity);
        Ok(true)
    }
}

#[cfg(test)]
#[path = "../tests/unit/viewport.rs"]
mod tests;
