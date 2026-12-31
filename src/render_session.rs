//! 渲染端持有唯一的成片发布权。窗口只持有当前版本；编码器拿不到 Trace、原始均值或后期参数。
mod comparison;
mod disk;
pub(crate) use disk::pilot_size;
mod encode;
pub(crate) use encode::{equirect_exr, equirect_png};
mod enhance;
pub(crate) use enhance::pass_size;
mod paged;
mod windows;
pub(crate) use paged::{PageProgress, Paging};
mod pixels;
mod plan;
mod replay;
pub(crate) use replay::replay_display;

use anyhow::{Context, Result, ensure};
use pixels::Pixels;
use plan::Profile;
pub(crate) use plan::{FrozenView, RenderPlan};
use rayweft_render_device_api::{FramePass, Sources};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use threert_render::live::{DisplayExposure, LiveCore, SensorHistory};
use wgpu as w;

// 一个任务只有一个机位。即使一个批次中两次拍相同机位，也不共享任务号。
#[derive(Clone)]
pub(crate) struct Request {
    pub id: u64,
    pub plan: RenderPlan,
    // 工作目录属于任务，不进入冻结配置或可发布元数据。
    paging: Option<(Paging, std::path::PathBuf)>,
}

impl Request {
    pub fn interactive(plan: RenderPlan) -> Self {
        Self {
            id: 0,
            plan,
            paging: None,
        }
    }
    pub fn new(plan: RenderPlan, mode: Option<Paging>, scratch: &std::path::Path) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            plan,
            paging: mode.map(|mode| (mode, scratch.to_owned())),
        }
    }
    pub fn mode(&self) -> Option<Paging> {
        self.paging.as_ref().map(|(mode, _)| *mode)
    }
}

/// 准备期、输入诊断和失效后的原生预览不能作为摄影的配置来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DisplayState {
    Ready,
    Preparing,
    InputProbe,
    Failed,
}
impl DisplayState {
    pub fn notice(self) -> Option<&'static str> {
        match self {
            Self::Ready => None,
            Self::Preparing => Some("增强准备中 · 原生预览，不能出图"),
            Self::InputProbe => Some("增强输入诊断 · 没有增强成片"),
            Self::Failed => Some("增强失败 · 仅供预览。请重试或确认关闭增强后重新预览"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Stamp {
    pub task: u64,
    pub version: u64,
    pub step: u32,
    pub accumulated: u32,
    pub complete: bool,
}

// 只在有完整像素和实际显影状态后构造一次。所有调度共用相同的版本发布。
struct Snapshot {
    step: u32,
    accumulated: u32,
    state: DisplayState,
    pixels: Arc<Pixels>,
    trace_size: [u32; 2],
    exposure: DisplayExposure,
    automatic: bool,
    frame: u32,
    transition: Option<&'static str>,
    schedule: Option<paged::Schedule>,
}

#[derive(Clone)]
pub(crate) struct RenderResult {
    pub stamp: Stamp,
    pub state: DisplayState,
    plan: RenderPlan,
    pixels: Arc<Pixels>,
    device: w::Device,
    queue: w::Queue,
    trace_size: [u32; 2],
    exposure: DisplayExposure,
    automatic: bool,
    history: f32,
    frame: u32,
    transition: Option<&'static str>,
    schedule: Option<paged::Schedule>,
}

impl RenderResult {
    pub fn ensure_ready(&self) -> Result<()> {
        if let Some(reason) = self.state.notice() {
            anyhow::bail!("{reason}");
        }
        Ok(())
    }
    pub fn matches_view(&self, view: &FrozenView) -> bool {
        &self.plan.view == view
    }
    pub fn size(&self) -> [u32; 2] {
        self.plan.size
    }
    pub fn preview_size(&self) -> [u32; 2] {
        self.pixels.disk.as_ref().map_or(self.size(), |d| d.preview)
    }
    pub fn display(&self) -> &w::Buffer {
        &self.pixels.display
    }
    pub fn has_hdr(&self) -> bool {
        (self.pixels.linear.is_some()
            || self
                .pixels
                .disk
                .as_ref()
                .is_some_and(disk::Disk::has_linear))
            && self.plan.profile.optics.supports_replay()
    }
    pub fn metadata(&self) -> serde_json::Value {
        serde_json::json!({
            "preview_only": self.state.notice(),
            "schema":2, "stamp":self.stamp, "plan":self.plan.describe(),
            "trace_size":self.trace_size, "effective_history":self.history,
            "paging": self.schedule, "preview_size": self.preview_size(),
            "exposure_scale":self.exposure.display, "exposure":self.exposure, "automatic":self.automatic,
            "frame_index": self.frame, "history_change":self.transition,
            "linear_hdr":self.has_hdr(), "progress_unit":"rendered_frames_not_independent_spp",
            "engine":"ThreeRT", "application":env!("CARGO_PKG_VERSION"),
        })
    }

    /// 全景合成只读同一版本已经封版的底片：线性 f32 RGBA。不重新渲染，也不改色彩。
    pub fn read_linear_rgba(&self) -> Result<Vec<f32>> {
        self.ensure_ready()?;
        let [w, h] = self.size();
        let count = w as usize * h as usize * 4;
        if let Some(disk) = &self.pixels.disk {
            let mut rows = disk.linear()?;
            let mut out = vec![0f32; count];
            let mut line = vec![[0f32; 4]; w as usize];
            for y in 0..h {
                disk::read_rows(&mut rows, w, y, &mut line)?;
                let start = y as usize * w as usize * 4;
                out[start..start + line.len() * 4].copy_from_slice(bytemuck::cast_slice(&line));
            }
            return Ok(out);
        }
        let hdr = self
            .pixels
            .linear
            .as_ref()
            .context("该成片仅有显示图，不能导出线性 HDR")?;
        pixels::read(&self.device, &self.queue, hdr, |bytes| {
            ensure!(bytes.len() == count * 4, "线性成片尺寸与画幅不符");
            Ok(bytemuck::cast_slice::<u8, f32>(bytes).to_vec())
        })
    }

    /// 全景合成只读同一版本的显示底片：BGRA8，已经是显示变换后的 sRGB 值。
    pub fn read_display_bgra(&self) -> Result<Vec<u8>> {
        self.ensure_ready()?;
        let [w, h] = self.size();
        let count = w as usize * h as usize * 4;
        if let Some(disk) = &self.pixels.disk {
            let mut out = Vec::with_capacity(count);
            disk.strips(&mut |y, bytes| {
                ensure!(y as usize * w as usize * 4 == out.len(), "显示成片行不连续");
                out.extend_from_slice(bytes);
                Ok(())
            })?;
            ensure!(out.len() == count, "显示成片尺寸与画幅不符");
            return Ok(out);
        }
        pixels::read(&self.device, &self.queue, self.display(), |bytes| {
            ensure!(bytes.len() == count, "显示成片尺寸与画幅不符");
            Ok(bytes.to_vec())
        })
    }
}

#[derive(Default)]
pub(crate) struct RenderSession {
    pages: Option<paged::Pages>,
    page_trace: Option<Vec<paged::Schedule>>,
    scene: u64,
    version: u64,
    latest: Option<RenderResult>,
    // 两帧轮换；编码器或其它消费者仍持有的槽绝不复用。
    spare: Option<Arc<Pixels>>,
    invalidated: Option<&'static str>,
}

impl RenderSession {
    pub fn scene_version(&self) -> u64 {
        self.scene
    }

    #[cfg(windows)]
    pub fn ensure_scene(&self, captured: u64) -> Result<()> {
        ensure!(
            self.scene == captured,
            "等待期间场景已编辑，请按新场景重新出图"
        );
        Ok(())
    }

    pub fn latest(&self) -> Result<&RenderResult> {
        self.latest
            .as_ref()
            .context("请等待当前场景的第一份光追成片")
    }
    pub fn held(&self) -> bool {
        self.latest.as_ref().is_some_and(|r| r.stamp.complete)
    }
    pub fn invalidate(&mut self, reason: &'static str) {
        if reason == "scene" {
            self.scene += 1;
        }
        self.latest = None;
        self.spare = None;
        self.invalidated = Some(reason);
    }
    pub fn plan(
        &self,
        core: &LiveCore,
        view: FrozenView,
        size: [u32; 2],
        provider: Option<&'static str>,
    ) -> Result<RenderPlan> {
        let profile = Profile::capture(core, provider)?;
        Ok(RenderPlan::new(self.scene, view, size, profile))
    }
    pub fn output_plan(&self, view: FrozenView, size: [u32; 2], exr: bool) -> Result<RenderPlan> {
        let current = self.latest()?;
        current.ensure_ready()?;
        if exr {
            current.plan.require_linear()?;
        }
        let [w, h] = size;
        ensure!(
            (1..=32768).contains(&w) && (1..=32768).contains(&h),
            "输出边长应在 1 到 32768 之间"
        );
        if needs_tiles(size) && !current.plan.enhanced() {
            current.plan.require_linear()?;
        }
        Ok(current.plan.retarget(view, size))
    }

    fn storage(&mut self, d: &w::Device, plan: &RenderPlan) -> Arc<Pixels> {
        let bytes = u64::from(plan.size[0]) * u64::from(plan.size[1]) * 4;
        self.spare
            .take()
            .filter(|p| {
                Arc::strong_count(p) == 1
                    && p.disk.is_none()
                    && p.display.size() == bytes
                    && p.linear.is_none() == plan.enhanced()
            })
            .unwrap_or_else(|| Arc::new(Pixels::allocate(d, plan.size, !plan.enhanced())))
    }

    /// 三个入口都在这里提交帧。step 是本次任务额外提交的帧数；累积数只含同计划、同取景的连续帧。
    fn render(
        &mut self,
        core: &mut LiveCore,
        request: &Request,
        step: u32,
        state: DisplayState,
        pass: Option<&mut Box<dyn FramePass>>,
    ) -> Result<()> {
        let plan = &request.plan;
        ensure!(
            self.scene == plan.scene && plan.size == [core.w, core.h],
            "场景版本或积分画幅已改变"
        );
        let probing = state == DisplayState::InputProbe;
        ensure!(
            pass.is_some() == (plan.enhanced() || probing) && !(probing && plan.enhanced()),
            "增强配置已改变，请重新预览"
        );
        let previous = self.latest.as_ref();
        if request.id == 0 {
            ensure!(step == 0, "实时预览不能计入任务预算");
        } else {
            ensure!(
                step > 0 && state == DisplayState::Ready,
                "等待有效成片后才能积分"
            );
            if step > 1 {
                ensure!(
                    previous.is_some_and(|r| r.stamp.task == request.id
                        && !r.stamp.complete
                        && r.stamp.step == step - 1),
                    "任务或阶段版本已失效"
                );
            }
            ensure!(
                Profile::capture(core, plan.profile.display_provider)? == plan.profile,
                "积分或重建设置已更改，请重新预览"
            );
        }
        let mut transition = previous.map_or(self.invalidated.or(Some("initial")), |r| {
            r.plan.transition(plan)
        });
        if matches!(transition, Some("profile" | "scene" | "extent" | "clips"))
            || (transition == Some("camera") && step != 0)
        {
            // 平滑漫游可利用运动重投影；离散跳到其它机位不借用旧相机历史。
            core.reset_history();
        }
        let count = previous.map_or(0, |r| r.stamp.accumulated);
        let pixels = self.storage(&core.g.device, plan);
        let device = core.g.device.clone();
        let queue = core.g.queue.clone();
        let frame_index = core.frame;
        let mut actual = None;
        let mut pass = pass;
        let mut encoded = Ok(());
        let history = if plan.profile.progressive_sensor && !probing {
            SensorHistory::Progressive
        } else {
            SensorHistory::Responsive
        };
        core.render_sensor(history, |encoder, frame| {
            actual = Some((frame.reset, frame.trace_size, frame.automatic));
            encoded = (|| -> Result<()> {
                ensure!(!frame.reconstruction_failed, "本帧重建失败，未发布回退画面");
                if !plan.enhanced() {
                    pixels.freeze_native(encoder, &frame)?;
                }
                if let Some(plugin) = &mut pass {
                    plugin.encode(
                        &device,
                        &queue,
                        encoder,
                        Sources {
                            radiance: frame.radiance,
                            guide: rayweft_render_device_api::Guide::Motion(frame.motion),
                            tile: None,
                            auto_exposure: frame.auto_exposure,
                            trace_size: frame.trace_size,
                            film_origin: [0; 2],
                            exposure: frame.exposure,
                            automatic: frame.automatic,
                        },
                        frame.reset,
                    )?;
                }
                Ok(())
            })();
        });
        encoded?;
        let (reset, trace_size, automatic) = actual.context("未生成本帧")?;
        if let Some(plugin) = pass
            && !probing
        {
            let output = plugin
                .submit(&device, &queue)?
                .context("增强插件没有提交本帧，未使用原生帧代替")?;
            let mut encoder = device.create_command_encoder(&Default::default());
            pixels.freeze_display(&mut encoder, output)?;
            queue.submit([encoder.finish()]);
        }
        // 不经 EV100 往返。自动曝光可能在辉光提取与最终合成之间发生变化。
        let exposure = core.display_exposure()?;
        ensure!(
            [exposure.metering, exposure.display]
                .iter()
                .all(|x| x.is_finite() && *x > 0.),
            "无效成片曝光"
        );
        if reset && transition.is_none() {
            transition = Some("engine_reset");
        }
        if transition.is_none()
            && let Some(prev) = &self.latest
            && prev.trace_size != trace_size
        {
            transition = Some("trace_extent");
        }
        if step > 1 {
            ensure!(
                transition.is_none(),
                "任务期间历史失效：{transition:?}，已停止保存"
            );
        }
        let accumulated = if transition.is_some() {
            1
        } else {
            count.saturating_add(1)
        };
        self.publish(
            core,
            request,
            Snapshot {
                step,
                accumulated,
                state,
                pixels,
                trace_size,
                exposure,
                automatic,
                frame: frame_index,
                transition,
                schedule: None,
            },
        );
        Ok(())
    }

    fn publish(&mut self, core: &LiveCore, request: &Request, snapshot: Snapshot) {
        let Snapshot {
            step,
            accumulated,
            state,
            pixels,
            trace_size,
            exposure,
            automatic,
            frame,
            transition,
            schedule,
        } = snapshot;
        self.version += 1;
        self.invalidated = None;
        let stamp = Stamp {
            task: request.id,
            version: self.version,
            step,
            accumulated,
            complete: false,
        };
        let result = RenderResult {
            stamp,
            state,
            plan: request.plan.clone(),
            pixels,
            device: core.g.device.clone(),
            queue: core.g.queue.clone(),
            trace_size,
            exposure,
            automatic: automatic || request.plan.metered_ev100.is_some(),
            history: core.history_len,
            frame,
            transition,
            schedule,
        };
        self.spare = self.latest.replace(result).and_then(|old| {
            (old.pixels.disk.is_none() && schedule.is_none()).then_some(old.pixels)
        });
    }

    // 只在预算决策之后、首位消费者拿到版本之前封版；不做第二次渲染或显影。
    pub fn finish(&mut self, core: &mut LiveCore, task: u64) -> Result<&RenderResult> {
        if let Some(pages) = &self.pages {
            ensure!(pages.can_finish(task), "不能完成其他任务或发布未完成的全幅");
            self.end_pages(core);
        }
        self.seal(task)
    }

    fn seal(&mut self, task: u64) -> Result<&RenderResult> {
        let result = self.latest.as_mut().context("任务尚无结果")?;
        ensure!(
            task != 0 && result.stamp.task == task && !result.stamp.complete,
            "不能完成旧任务或重复发布"
        );
        result.stamp.complete = true;
        Ok(result)
    }
}

#[cfg(test)]
#[path = "../tests/unit/render_session.rs"]
mod tests;

pub(crate) fn needs_tiles([w, h]: [u32; 2]) -> bool {
    u64::from(w) * u64::from(h) > 4_194_304 || w.max(h) > 4096
}
