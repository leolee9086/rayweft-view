//! 分块只改变调度。一次 tick 最多推进一个工作窗的一帧。先导和不完整的一轮
//! 不会分配成片版本号；摄影只能让已经覆盖全幅的版本停止收敛。
use super::*;
use threert_render::live::{NATIVE_EPOCH_FRAMES, NativeEpoch, NativeHistory, NativeLayout};

const PILOT: u32 = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Paging {
    edge: Option<u32>,
    reverse: bool,
    limit: u32,
    timed: bool,
    final_only: bool,
}

impl Paging {
    /// 显式边长用于对照，也允许资源较少的设备提前分页。
    pub fn select(
        size: [u32; 2],
        edge: Option<u32>,
        reverse: bool,
        limit: u32,
        timed: bool,
    ) -> Option<Self> {
        (edge.is_some() || needs_tiles(size)).then_some(Self {
            edge,
            reverse,
            limit,
            timed,
            final_only: false,
        })
    }

    /// 无头固定预算没有中间预览消费者。计时模式仍在每次完整发布后决定是否停止。
    pub fn headless(mut self) -> Self {
        self.final_only = !self.timed;
        self
    }

    fn needs_output(self, next: u32) -> bool {
        !self.final_only || next == self.limit
    }

    // 时间模式以完整的一帧为最小预算单位，绝不在一幅图内提前截断。
    // 边长只管空间。无窗直接填满安全段；窗口在原本一段即可完成时先发一次早期预览。
    // 已经需要分段时沿用容量边界，避免人为多一次双代历史交换。
    fn segment(self, done: u32, maximum: u32) -> u32 {
        if self.timed {
            return 1;
        }
        let remaining = self.limit - done;
        if self.final_only {
            return remaining.min(maximum);
        }
        let capacity = maximum.min(NATIVE_EPOCH_FRAMES);
        if done == 0 && remaining <= capacity {
            return (remaining / 4).max(1);
        }
        remaining.min(capacity)
    }

    // 只有至少三个段时，才会在一个段结束后同时持有上一代和下一代。
    // 先用已经选定的帧上限模拟完整排程，不能用请求总帧数直接猜代数。
    fn history_banks(self, maximum: u32) -> u32 {
        let mut done = 0;
        let mut segments = 0;
        while done < self.limit {
            let samples = self.segment(done, maximum);
            if samples == 0 {
                return 2;
            }
            done += samples;
            segments += 1;
            if segments > 2 {
                return 2;
            }
        }
        1
    }
}

/// 工作窗提交只是本段内部进度，不能充当有效全幅样本或成片版本。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageProgress {
    Training(u32),
    Enhancing {
        done: u32,
        total: u32,
    },
    Rendering {
        from: u32,
        to: u32,
        done: u64,
        total: u64,
    },
}

impl std::fmt::Display for PageProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Training(n) => write!(f, "全景缓存预热 {n}/{PILOT} · 不计入成片"),
            Self::Enhancing { done, total } => write!(f, "全幅增强 · 工作窗 {done}/{total}"),
            Self::Rendering {
                from,
                to,
                done,
                total,
            } => write!(f, "全幅第 {from}–{to} 帧 · 分块提交 {done}/{total}"),
        }
    }
}

#[derive(Clone, Copy, serde::Serialize)]
pub(super) struct Schedule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) enhancement: Option<enhance::Layout>,
    pub(super) pilot_frames: u32,
    pub(super) pilot_size: [u32; 2],
    // 只有显式指定核心边长时才是等距核心。自动网格由工作尺寸和窗数确定真实交界。
    pub(super) edge: Option<u32>,
    pub(super) work: [u32; 2],
    pub(super) grid: [u32; 2],
    pub(super) reverse: bool,
    pub(super) first_frame: u32,
    pub(super) frames: u32,
}

pub(super) struct Pages {
    task: u64,
    mode: Paging,
    pilot: u32,
    // done 是封存的历史进度，published 才是调用者可以展示和完成的进度。
    done: u32,
    published: u32,
    layout: Option<NativeLayout>,
    epoch: Option<NativeEpoch>,
    current: Option<Schedule>,
    capture_distance: bool,
    capture: Option<enhance::Capture>,
    pending: Option<enhance::Pending>,
    history: Option<NativeHistory>,
}

impl Pages {
    fn new(task: u64, mode: Paging, pilot: u32) -> Self {
        Self {
            task,
            mode,
            pilot,
            done: 0,
            published: 0,
            layout: None,
            epoch: None,
            current: None,
            capture_distance: false,
            capture: None,
            pending: None,
            history: None,
        }
    }

    pub(super) fn can_finish(&self, task: u64) -> bool {
        self.task == task
            && self.epoch.is_none()
            && self.pending.is_none()
            && self.published > 0
            && self.published == self.done
    }
}

impl RenderSession {
    /// 对照请求在每段封存后留下工作尺寸与网格。常规请求不分配这份历史。
    pub(crate) fn trace_pages(&mut self) {
        self.page_trace = Some(Vec::new());
    }

    /// 仅在无窗固定帧数的完整成片之间调用。第一版照常封版，但只在最后一遍
    /// 才结束只读缓存期。两遍不共享屏幕历史、版号或完成状态。
    pub(crate) fn repeat_pages(
        &mut self,
        first: &Request,
        other_edge: Option<u32>,
    ) -> Result<(RenderResult, Request)> {
        let pages = self.pages.as_ref().context("没有待复核的分页成片")?;
        let mode = pages.mode;
        ensure!(
            pages.can_finish(first.id)
                && first.mode() == Some(mode)
                && mode.final_only
                && !mode.timed
                && pages.done == mode.limit
                && pages.history.is_none()
                && pages.pilot == 0,
            "对照要求完成固定帧数的分页成片"
        );
        let image = self.latest()?;
        ensure!(
            image.plan.transition(&first.plan).is_none() && image.pixels.disk.is_some(),
            "成片计划与分页任务不符"
        );
        let (_, scratch) = first.paging.as_ref().context("缺少成片临时目录")?;
        let next = match other_edge {
            Some(edge) => Paging {
                edge: Some(edge),
                ..mode
            },
            None => Paging {
                reverse: !mode.reverse,
                ..mode
            },
        };
        let request = Request::new(first.plan.clone(), Some(next), scratch);
        // 换序时复用当初选定的布局。若重新查询显存，可用空间变化也会改变网格。
        let layout = if other_edge.is_none() {
            pages.layout
        } else {
            None
        };
        // 只继承本次插件要求的引导类型；每一遍都会重新采集，绝不借用上一遍的像素。
        let capture_distance = pages.capture_distance;
        let sealed = self.seal(first.id)?.clone();
        let mut pending = Pages::new(request.id, next, 0);
        pending.capture_distance = capture_distance;
        pending.layout = layout;
        self.pages = Some(pending);
        Ok((sealed, request))
    }

    pub fn paging(&self) -> bool {
        self.pages.is_some()
    }

    pub fn page_progress(&self) -> Option<PageProgress> {
        let p = self.pages.as_ref()?;
        if let Some(pending) = &p.pending {
            let (done, total) = pending.progress();
            return Some(PageProgress::Enhancing { done, total });
        }
        if let Some(epoch) = &p.epoch {
            let (done, total) = epoch.progress();
            return Some(PageProgress::Rendering {
                from: p.done + 1,
                to: p.done + epoch.samples(),
                done,
                total,
            });
        }
        (p.done == 0).then_some(PageProgress::Training(PILOT - p.pilot))
    }

    /// 在推进前查询。首个提交时可能尚未建立分页对象。
    pub fn warming(&self, request: &Request) -> bool {
        request.mode().is_some()
            && self
                .pages
                .as_ref()
                .map_or(request.plan.profile.cache, |pages| pages.pilot != 0)
    }

    pub fn end_pages(&mut self, core: &mut LiveCore) {
        if self.pages.take().is_some() {
            core.end_film_window();
        }
    }

    /// 与窗口的整帧提交共用一份请求、版本号和保存器。None 意味着本次提交
    /// 还没有可以展示的新版本，调用端不能用工作窗画面替代它。
    pub fn advance(
        &mut self,
        core: &mut LiveCore,
        request: &Request,
        done: u32,
        state: DisplayState,
        pass: Option<&mut Box<dyn FramePass>>,
    ) -> Result<Option<u32>> {
        let Some((mode, scratch)) = &request.paging else {
            ensure!(self.pages.is_none(), "旧分页任务尚未结束");
            let next = if request.id == 0 { 0 } else { done + 1 };
            self.render(core, request, next, state, pass)?;
            return Ok(Some(next));
        };
        let result = if state == DisplayState::Ready && pass.is_some() == request.plan.enhanced() {
            self.advance_page(core, request, done, *mode, scratch, pass)
        } else {
            Err(anyhow::anyhow!("分页成片与增强插件状态不符"))
        };
        if result.is_err() {
            self.end_pages(core);
        }
        result
    }

    fn advance_page(
        &mut self,
        core: &mut LiveCore,
        request: &Request,
        done: u32,
        mode: Paging,
        scratch: &std::path::Path,
        pass: Option<&mut Box<dyn FramePass>>,
    ) -> Result<Option<u32>> {
        let plan = &request.plan;
        ensure!(
            request.id != 0 && self.scene == plan.scene && done < mode.limit,
            "无效的分页任务或帧序号"
        );
        if self.pages.is_none() {
            ensure!(done == 0, "缺失上一段历史");
            let capture_distance = if let Some(plugin) = pass.as_ref() {
                enhance::needs_capture(plugin.as_ref(), plan.size)?
            } else {
                plan.require_linear()?;
                false
            };
            core.validate_native_film()?;
            ensure!(
                Profile::capture(core, plan.profile.display_provider)? == plan.profile,
                "渲染配置已更改，请重新预览"
            );
            let pilot = if core.has_film_cache() { PILOT } else { 0 };
            self.spare = None;
            let mut pages = Pages::new(request.id, mode, pilot);
            pages.capture_distance = capture_distance;
            self.pages = Some(pages);
            if pilot > 0 {
                let [w, h] = pilot_size(plan.size);
                core.resize(w, h)?;
                core.begin_film_pilot(plan.size)?;
            }
        }
        let pages = self.pages.as_mut().unwrap();
        ensure!(
            pages.task == request.id && pages.mode == mode && pages.published == done,
            "分页任务被替换"
        );
        if pages.pilot != 0 {
            let mut ok = false;
            core.render_with_inputs(1, None, |_, frame| ok = !frame.reconstruction_failed);
            ensure!(ok, "先导重建失败，未发布成片");
            pages.pilot -= 1;
            if pages.pilot == 0 {
                core.freeze_film_cache()?;
                // 划清预热与正式预算：最后几次尚未执行的 GPU 提交属于预热。
                core.g.device.poll(wgpu::PollType::wait_indefinitely())?;
            }
            return Ok(None);
        }
        let exposure = plan
            .profile
            .optics
            .fixed_exposure()
            .context("分页前未锁定全画幅曝光")?;
        if let Some(pending) = &mut pages.pending {
            let plugin = pass.context("缺少分块增强插件")?;
            // 读回后即隔离插件历史，包括失败、用户取消后马上回到同尺寸视口的情况。
            let ready = pending.step(core, plugin.as_mut(), exposure);
            plugin.suspend();
            if !ready? {
                return Ok(None);
            }
            let pending = pages.pending.take().unwrap();
            let schedule = pending.schedule;
            return self.publish_page(core, request, schedule, exposure, pending.finish(core)?);
        }
        let done = pages.done;
        if pages.epoch.is_none() {
            ensure!(
                Profile::capture(core, plan.profile.display_provider)? == plan.profile,
                "积分或重建配置在段间改变"
            );
            // 先导冻结后再读一次真实余量。整次任务固定分配和相位，不随瞬时负载反复缩放。
            let layout = match pages.layout {
                Some(layout) => layout,
                None => {
                    let frames = if mode.timed { 1 } else { mode.limit };
                    let layout = NativeLayout::select(core, plan.size, mode.edge, frames)?;
                    let banks = mode.history_banks(layout.frame_limit());
                    let layout = layout.with_history_banks(banks)?;
                    pages.layout = Some(layout);
                    layout
                }
            };
            let samples = mode.segment(done, layout.frame_limit());
            let next = done + samples;
            let open_swap = || tempfile::tempfile_in(scratch).context("无法创建全幅时域历史");
            let linear = mode
                .needs_output(next)
                .then(|| tempfile::tempfile_in(scratch))
                .transpose()
                .context("无法创建线性成片")?;
            pages.epoch = Some(layout.begin(
                core,
                samples,
                mode.reverse,
                pages.history.take(),
                linear,
                (next < mode.limit).then_some(&open_swap),
            )?);
            let epoch = pages.epoch.as_ref().unwrap();
            let (work, grid) = epoch.geometry();
            let schedule = Schedule {
                pilot_frames: if core.has_film_cache() { PILOT } else { 0 },
                pilot_size: pilot_size(plan.size),
                edge: mode.edge,
                work,
                grid,
                reverse: mode.reverse,
                first_frame: done,
                frames: samples,
                enhancement: None,
            };
            if mode.needs_output(next) && pages.capture_distance {
                pages.capture = Some(enhance::Capture::new(core, plan.size, &schedule, scratch)?);
            }
            pages.current = Some(schedule);
        }
        let epoch = pages.epoch.as_mut().unwrap();
        let sealed = epoch.step(core)?;
        let schedule = pages.current.as_ref().unwrap();
        if let Some(capture) = &mut pages.capture {
            let submitted = epoch.progress().0;
            let frames = u64::from(epoch.samples());
            if submitted.is_multiple_of(frames) {
                capture.save(core, schedule, submitted / frames)?;
            }
        }
        if !sealed {
            return Ok(None);
        }
        let epoch = pages.epoch.take().unwrap();
        let schedule = pages.current.take().unwrap();
        let next = done + epoch.samples();
        ensure!(
            Profile::capture(core, plan.profile.display_provider)? == plan.profile,
            "工作窗改变了渲染配置"
        );

        if !mode.needs_output(next) {
            if let Some(trace) = &mut self.page_trace {
                trace.push(schedule);
            }
            pages.history = Some(epoch.seal_history()?);
            pages.done = next;
            return Ok(None);
        }
        let (linear, history) = epoch.seal()?;
        pages.history = history;
        pages.done = next;
        if let Some(plugin) = pass {
            pages.pending = Some(enhance::Pending::new(
                core,
                plugin.as_ref(),
                plan.size,
                linear,
                pages.capture.take(),
                schedule,
                scratch,
            )?);
            return Ok(None);
        }
        let pixels = disk::Disk::develop(core, plan, linear, next - 1, exposure, scratch)?;
        self.publish_page(core, request, schedule, exposure, pixels)
    }

    fn publish_page(
        &mut self,
        core: &LiveCore,
        request: &Request,
        schedule: Schedule,
        exposure: DisplayExposure,
        pixels: Arc<Pixels>,
    ) -> Result<Option<u32>> {
        let plan = &request.plan;
        let pages = self.pages.as_mut().unwrap();
        // 首击采集结束时还没有增强布局。只有真正发布后才能记录本遍实际用过的两张网格。
        if let Some(trace) = &mut self.page_trace {
            trace.push(schedule);
        }
        let next = pages.done;
        let first = pages.published == 0;
        pages.published = next;
        let frame = next - 1;
        let transition = if first {
            Some(
                self.latest
                    .as_ref()
                    .and_then(|r| r.plan.transition(plan))
                    .unwrap_or("paged_history"),
            )
        } else {
            None
        };
        self.publish(
            core,
            request,
            Snapshot {
                step: next,
                accumulated: next,
                state: DisplayState::Ready,
                pixels,
                trace_size: plan.size,
                exposure,
                automatic: false,
                frame,
                transition,
                schedule: Some(schedule),
            },
        );
        Ok(Some(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publishing_is_not_the_history_clock() {
        for n in [1, 16, 17, 64, 256] {
            let desktop = Paging::select([3840, 2160], None, false, n, false).unwrap();
            let timed = Paging::select([3840, 2160], None, false, n, true)
                .unwrap()
                .headless();
            let batch = desktop.headless();
            let mut done = 0;
            let mut versions = 0;
            while done < n {
                assert_eq!(batch.segment(done, n), n - done);
                assert_eq!(timed.segment(done, n), 1);
                assert!(timed.needs_output(done + 1));
                done += batch.segment(done, NATIVE_EPOCH_FRAMES);
                assert!(desktop.needs_output(done));
                versions += u32::from(batch.needs_output(done));
            }
            assert_eq!((done, versions), (n, 1));
        }
    }

    #[test]
    fn desktop_preview_boundaries_are_complete_epochs() {
        for n in [1, 2, 3, 4, 5, 8, 19, 64, 97, 8192] {
            let p = Paging::select([7680, 4320], None, false, n, false).unwrap();
            let mut done = 0;
            let mut versions = 0;
            while done < n {
                let s = p.segment(done, NATIVE_EPOCH_FRAMES);
                assert!((1..=NATIVE_EPOCH_FRAMES).contains(&s));
                done += s;
                versions += 1;
            }
            assert_eq!(done, n);
            assert_eq!(versions, n.div_ceil(NATIVE_EPOCH_FRAMES).max(n.min(2)));
        }
    }

    #[test]
    fn explicit_edge_changes_space_only_and_respects_capacity() {
        let size = [2049, 2048];
        let p = Paging::select(size, Some(959), true, 16, false)
            .unwrap()
            .headless();
        assert_eq!([0, 4, 8].map(|done| p.segment(done, 16)), [16, 12, 8]);
        assert_eq!([0, 6, 12].map(|done| p.segment(done, 6)), [6, 6, 4]);
        let preview = Paging::select(size, Some(959), false, 4, false).unwrap();
        assert_eq!([0, 1].map(|done| preview.segment(done, 4)), [1, 3]);
        assert_eq!(preview.headless().segment(0, 4), 4);
        let a = Paging::select(size, None, true, 17, false)
            .unwrap()
            .headless();
        assert_eq!([0, 6, 12].map(|done| a.segment(done, 6)), [6, 6, 5]);
        assert_eq!(a.segment(0, 17), 17);
    }

    #[test]
    fn history_banks_follow_segment_overlap() {
        let final_only = |limit| {
            Paging::select([3840, 2160], None, false, limit, false)
                .unwrap()
                .headless()
                .history_banks(16)
        };
        assert_eq!(final_only(16), 1);
        assert_eq!(final_only(32), 1);
        assert_eq!(final_only(48), 2);

        let desktop = Paging::select([3840, 2160], None, false, 32, false).unwrap();
        assert_eq!(desktop.history_banks(16), 1);
        assert_eq!(
            Paging::select([3840, 2160], None, false, 2, true)
                .unwrap()
                .history_banks(1),
            1
        );
        assert_eq!(
            Paging::select([3840, 2160], None, false, 3, true)
                .unwrap()
                .history_banks(1),
            2
        );
    }
}
