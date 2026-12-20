//! 分块只改变调度。一次 tick 最多推进一个工作窗的一帧。先导和不完整的一轮
//! 不会分配成片版本号；摄影只能让已经覆盖全幅的版本停止收敛。
use super::*;
use threert_render::live::{NATIVE_EPOCH_FRAMES, NativeEpoch, NativeHistory};

const PILOT: u32 = 32;
const DEFAULT_EDGE: u32 = 960;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Paging {
    edge: u32,
    reverse: bool,
    limit: u32,
    timed: bool,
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
            edge: edge.unwrap_or(DEFAULT_EDGE),
            reverse,
            limit,
            timed,
        })
    }

    // 时间模式以完整的一帧为最小预算单位，绝不在一幅图内提前截断。
    // 固定帧模式至少发布首段、中段和最终段，长任务继续按有界段交换历史。
    fn segment(self, done: u32) -> u32 {
        if self.timed {
            return 1;
        }
        let early = (self.limit / 4).clamp(1, NATIVE_EPOCH_FRAMES);
        let middle = self.limit.div_ceil(2);
        [early, middle, self.limit]
            .into_iter()
            .find(|&n| n > done)
            .map_or(0, |n| (n - done).min(NATIVE_EPOCH_FRAMES))
    }
}

/// 工作窗提交只是本段内部进度，不能充当有效全幅样本或成片版本。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageProgress {
    Training(u32),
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
    pilot_frames: u32,
    pilot_size: [u32; 2],
    edge: u32,
    reverse: bool,
    first_frame: u32,
    frames: u32,
}

pub(super) struct Pages {
    task: u64,
    mode: Paging,
    pilot: u32,
    done: u32,
    epoch: Option<NativeEpoch>,
    history: Option<NativeHistory>,
}

impl Pages {
    pub(super) fn can_finish(&self, task: u64) -> bool {
        self.task == task && self.epoch.is_none() && self.done > 0
    }
}

impl RenderSession {
    pub fn paging(&self) -> bool {
        self.pages.is_some()
    }

    pub fn page_progress(&self) -> Option<PageProgress> {
        let p = self.pages.as_ref()?;
        if let Some(epoch) = &p.epoch {
            let (done, total) = epoch.progress();
            return Some(PageProgress::Rendering {
                from: p.done + 1,
                to: p.done + p.mode.segment(p.done),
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
        ensure!(
            pass.is_none() && state == DisplayState::Ready && !request.plan.enhanced(),
            "增强插件不提供跨块历史，不能以原生渲染替代；请改用支持的画幅或关闭增强后重新预览"
        );
        let result = self.advance_page(core, request, done, *mode, scratch);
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
    ) -> Result<Option<u32>> {
        let plan = &request.plan;
        ensure!(
            request.id != 0 && self.scene == plan.scene && done < mode.limit,
            "无效的分页任务或帧序号"
        );
        if self.pages.is_none() {
            ensure!(done == 0, "缺失上一段历史");
            plan.require_linear()?;
            core.validate_native_film()?;
            ensure!(
                Profile::capture(core, None)? == plan.profile,
                "渲染配置已更改，请重新预览"
            );
            let pilot = if core.has_film_cache() { PILOT } else { 0 };
            self.spare = None;
            self.pages = Some(Pages {
                task: request.id,
                mode,
                pilot,
                done: 0,
                epoch: None,
                history: None,
            });
            if pilot > 0 {
                let [w, h] = pilot_size(plan.size);
                core.resize(w, h)?;
                core.begin_film_pilot(plan.size)?;
            }
        }
        let pages = self.pages.as_mut().unwrap();
        ensure!(
            pages.task == request.id && pages.mode == mode && pages.done == done,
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
        let samples = mode.segment(done);
        let next = done + samples;
        if pages.epoch.is_none() {
            ensure!(
                Profile::capture(core, None)? == plan.profile,
                "积分或重建配置在段间改变"
            );
            let swap = (next < mode.limit)
                .then(|| tempfile::tempfile_in(scratch))
                .transpose()
                .context("无法创建全幅时域历史")?;
            pages.epoch = Some(NativeEpoch::new(
                core,
                plan.size,
                mode.edge,
                samples,
                mode.reverse,
                pages.history.take(),
                tempfile::tempfile_in(scratch).context("无法创建线性成片")?,
                swap,
            )?);
        }
        if !pages.epoch.as_mut().unwrap().step(core)? {
            return Ok(None);
        }
        let (linear, history) = pages.epoch.take().unwrap().seal()?;
        pages.history = history;
        pages.done = next;
        ensure!(
            Profile::capture(core, None)? == plan.profile,
            "工作窗改变了渲染配置"
        );
        let exposure = plan
            .profile
            .optics
            .fixed_exposure()
            .context("尚不支持跨块自动曝光")?;
        let frame = next - 1;
        let pixels = disk::Disk::develop(core, plan, linear, frame, exposure, scratch)?;
        let transition = if done == 0 {
            Some(
                self.latest
                    .as_ref()
                    .and_then(|r| r.plan.transition(plan))
                    .unwrap_or("paged_history"),
            )
        } else {
            None
        };
        let schedule = Schedule {
            pilot_frames: if core.has_film_cache() { PILOT } else { 0 },
            pilot_size: pilot_size(plan.size),
            edge: mode.edge,
            reverse: mode.reverse,
            first_frame: done,
            frames: samples,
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
    fn budget_boundaries_are_complete_epochs() {
        for n in [1, 2, 3, 4, 5, 8, 19, 64, 97, 8192] {
            let p = Paging::select([7680, 4320], None, false, n, false).unwrap();
            let mut done = 0;
            let mut versions = 0;
            while done < n {
                let s = p.segment(done);
                assert!((1..=NATIVE_EPOCH_FRAMES).contains(&s));
                done += s;
                versions += 1;
            }
            assert_eq!(done, n);
            assert!(versions >= n.min(3));
        }
    }
}
