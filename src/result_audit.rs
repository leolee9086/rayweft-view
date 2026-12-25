//! 仅 --smoke-rt 的硬件证据。读取真实交换链中已绘制、尚未加 UI 的场景层。
//! 该方向严格单向：这里可以消费成片，摄影和编码器不能消费交换链。
use crate::render_session::{RenderResult, Stamp};
use anyhow::{Context, Result, ensure};
use std::path::PathBuf;
use wgpu as w;

// 只按交换链实际读到的版本推进；预热重置、合并重绘与异步写盘都可能改变事件数。
#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Warmup,
    Ready,
    Photographing,
    Retaining,
    Moving(u32),
    Switching,
    Encoding,
}

pub enum Action {
    Redraw,
    Rotate,
    Switch(PathBuf),
    Wait,
}

pub struct Audit {
    root: PathBuf,
    phase: Phase,
    budget: u32,
    seen: Option<Stamp>,
    first: Option<RenderResult>,
    last: Option<RenderResult>,
    read_again: bool,
    delayed: Vec<std::sync::mpsc::Sender<()>>,
    switch: Option<PathBuf>,
}

impl Audit {
    pub fn enable(
        config: &mut w::SurfaceConfiguration,
        surface: &w::Surface,
        adapter: &w::Adapter,
    ) -> Result<Option<Self>> {
        let Some(root) = std::env::var_os("RAYWEFT_TEST_AUDIT") else {
            return Ok(None);
        };
        ensure!(
            surface
                .get_capabilities(adapter)
                .usages
                .contains(w::TextureUsages::COPY_SRC)
                && matches!(
                    config.format,
                    w::TextureFormat::Bgra8UnormSrgb | w::TextureFormat::Rgba8UnormSrgb
                ),
            "此交换链不能按原始字节读取场景层"
        );
        config.usage |= w::TextureUsages::COPY_SRC;
        let budget = std::env::var("RAYWEFT_TEST_FRAMES")
            .ok()
            .map(|v| v.parse())
            .transpose()?
            .unwrap_or(8);
        Ok(Some(Self {
            root: root.into(),
            phase: Phase::Warmup,
            budget,
            seen: None,
            first: None,
            last: None,
            read_again: false,
            delayed: Vec::new(),
            switch: std::env::var_os("RAYWEFT_TEST_SWITCH_DOCUMENT").map(PathBuf::from),
        }))
    }

    // 仅审计需要窗口逐一读出早、中、末三版。普通任务可合并显示请求。
    pub fn needs_present(&self, result: &RenderResult) -> bool {
        let s = result.stamp;
        self.seen != Some(s)
            && s.task != 0
            && (s.step == 1 || s.step == self.budget / 2 || s.complete)
    }

    // 阻塞写入器而非渲染器；测试必须证明首读发生在下一任务、四帧移动或换文档之后。
    pub fn delay(&mut self) -> std::sync::mpsc::Receiver<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.delayed.push(tx);
        rx
    }
    fn replaced(&self, current: &RenderResult) -> bool {
        self.last.as_ref().is_some_and(|old| {
            old.metadata()["plan"]["scene"] != current.metadata()["plan"]["scene"]
        })
    }
    fn release(&mut self, current: &RenderResult) -> Result<()> {
        let old = self.last.as_ref().context("无待写的成片")?;
        ensure!(
            current.stamp.version > old.stamp.version && current.stamp.task == 0,
            "没有在旧成片写入前生成新版本"
        );
        if self.switch.is_some() {
            ensure!(
                current.metadata()["plan"]["scene"] != old.metadata()["plan"]["scene"],
                "文档切换没有使场景版本失效"
            );
        }
        println!("audit_release={}", current.metadata());
        for tx in self.delayed.drain(..) {
            tx.send(()).context("延迟写入线程提前退出")?;
        }
        self.phase = Phase::Encoding;
        Ok(())
    }

    pub fn submit(
        &mut self,
        device: &w::Device,
        queue: &w::Queue,
        encoder: w::CommandEncoder,
        target: &w::Texture,
        result: &RenderResult,
    ) -> Result<()> {
        let stamp = result.stamp;
        if result.state.notice().is_some() {
            queue.submit([encoder.finish()]);
            return Ok(());
        }
        let same = self.seen == Some(stamp);
        if same && stamp.complete && self.phase == Phase::Retaining && !self.read_again {
            self.read_again = true;
            let image = crate::export::readback(device, queue, encoder, target)?;
            crate::save_png(&self.root.join("retained.png"), image)?;
            println!("audit_retained={}", result.metadata());
            return Ok(());
        }
        let initial = self.warming() && stamp.task == 0 && stamp.accumulated == 128;
        let capture = !same
            && (initial
                || (stamp.task != 0
                    && (stamp.step == 1 || stamp.step == self.budget / 2 || stamp.complete)));
        self.seen = Some(stamp);
        if !capture {
            queue.submit([encoder.finish()]);
            return Ok(());
        }
        // 不从显示缓冲推测窗口所见，也不重画到另一个纹理。
        let image = crate::export::readback(device, queue, encoder, target)?;
        let suffix = match self.first.as_ref() {
            Some(first) if first.stamp.task != stamp.task => {
                format!("t{}-{}", stamp.task, stamp.step)
            }
            _ => stamp.step.to_string(),
        };
        println!("audit_result={}", result.metadata());
        crate::save_png(&self.root.join(format!("scene-{suffix}.png")), image)?;
        result.save_png(&self.root.join(format!("published-{suffix}.png")))?;
        if initial {
            self.phase = Phase::Ready;
        }
        if stamp.task != 0 && self.first.is_none() {
            self.first = Some(result.clone());
        }
        // 在线性空间核查点击前、中段、完成；大幅面只读最终版，以免改变进度计时。
        if result.has_hdr()
            && (stamp.complete
                || ((initial || stamp.step == self.budget / 2)
                    && std::env::var_os("RAYWEFT_TEST_LINEAR_STAGES").is_some()))
        {
            result.save_linear(&self.root.join(format!("published-{suffix}.exr")))?;
        }
        if stamp.complete {
            self.last = Some(result.clone());
            self.read_again = false;
        }
        Ok(())
    }

    pub fn warming(&self) -> bool {
        self.phase == Phase::Warmup
    }

    pub fn start(&mut self) -> bool {
        if self.phase != Phase::Ready {
            return false;
        }
        self.phase = Phase::Photographing;
        true
    }

    // 有界队列按提交顺序返回回执；只有最后一张成功写入才结束测试。
    pub fn encoding(&self) -> bool {
        self.phase == Phase::Encoding
    }

    pub fn finish(&self, stamp: Stamp) -> Result<()> {
        let last = self.last.as_ref().context("缺少封版记录")?;
        ensure!(last.stamp == stamp, "写盘回执与终版不符");
        Ok(())
    }

    // 调用者已实际呈现当前版本；另一次独立重绘才算保留读回。
    pub fn after_present(
        &mut self,
        current: &RenderResult,
        busy: bool,
        target: &std::path::Path,
    ) -> Result<Action> {
        if self.phase == Phase::Encoding {
            return Ok(Action::Wait);
        }
        if self.phase == Phase::Switching {
            if !self.replaced(current) {
                return Ok(Action::Wait);
            }
            self.release(current)?;
            return Ok(Action::Wait);
        }
        let old = self.last.as_ref().context("未发布任务终版")?;
        let tick = match self.phase {
            Phase::Photographing | Phase::Retaining => {
                ensure!(
                    current.stamp == old.stamp,
                    "终版未留在窗口：{:?} → {:?}",
                    old.stamp,
                    current.stamp
                );
                if self.phase == Phase::Photographing {
                    self.phase = Phase::Retaining;
                    return Ok(Action::Redraw);
                }
                ensure!(self.read_again, "没有读取保留的实际场景层");
                self.phase = Phase::Moving(1);
                return Ok(Action::Rotate);
            }
            Phase::Moving(tick) => tick,
            _ => anyhow::bail!("实窗验收阶段错误"),
        };
        // 四次新帧足以绕过双槽缓存；旧图仍须等于最初读取的版本。
        ensure!(
            current.stamp.task == 0 && current.stamp.version > old.stamp.version,
            "移动镜头后未恢复实时积分"
        );
        ensure!(
            current.stamp.accumulated == tick,
            "新机位累计帧数与预期不符"
        );
        if tick < 4 {
            self.phase = Phase::Moving(tick + 1);
            return Ok(Action::Redraw);
        }
        self.first
            .as_ref()
            .context("缺少第一阶段")?
            .save_png(&self.root.join("first-after.png"))?;
        old.save_png(&self.root.join("final-after.png"))?;
        if old.has_hdr() {
            old.save_linear(&self.root.join("final-after.exr"))?;
        }
        println!("audit_moved={}", current.metadata());
        ensure!(busy, "旧图编码未按计划挂起");
        ensure!(!target.exists(), "编码开始前已有输出");
        if let Some(next) = &self.switch {
            self.phase = Phase::Switching;
            return Ok(Action::Switch(next.clone()));
        }
        self.release(current)?;
        Ok(Action::Wait)
    }
}

// 冒烟测试只操作自身的窗口。按实际积分和发布位置触发，不按重绘次数猜测。
use crate::viewport::Viewport;
use std::time::{Duration, Instant};

// 只在实窗探针中计时。起点是第一笔尚未呈现的分块提交，终点是主窗
// 交还交换链帧；被后续提交合并的读数共享起点，不把最新一笔当成等待起点。
#[derive(Default)]
struct ProgressProbe {
    pending: Option<Instant>,
    waits: Vec<Duration>,
    submissions: u32,
    max_slice: u32,
}

impl ProgressProbe {
    fn submitted(&mut self, view: &Viewport) {
        self.submissions += 1;
        if matches!(
            view.session.page_progress(),
            Some(crate::render_session::PageProgress::Rendering { .. })
        ) {
            self.pending.get_or_insert_with(Instant::now);
        }
    }

    fn report(&mut self, stamp: Stamp) -> Result<()> {
        ensure!(self.max_slice <= 4, "单次时间片超过提交预算");
        ensure!(!self.waits.is_empty(), "没有呈现分块进度");
        self.waits.sort_unstable();
        let n = self.waits.len();
        println!(
            "photo_feedback presents={n} median_us={} p95_us={} max_us={} max_slice={} step={} version={}",
            self.waits[n / 2].as_micros(),
            self.waits[(n * 95).div_ceil(100) - 1].as_micros(),
            self.waits[n - 1].as_micros(),
            self.max_slice,
            stamp.step,
            stamp.version,
        );
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct ShotProbe {
    progress: Option<ProgressProbe>,
    cancel: Option<String>,
    navigate: bool,
    pub cancelled: bool,
    pub background: bool,
    pub restored: bool,
    presents: u32,
    pause: Option<(Instant, Stamp, u64)>,
    resumed: Option<Stamp>,
    pub pressure: bool,
    blocked: bool,
}

impl ShotProbe {
    pub fn new(smoke: bool) -> Self {
        if !smoke {
            return Self::default();
        }
        Self {
            progress: std::env::var_os("RAYWEFT_TEST_PROGRESS").map(|_| ProgressProbe::default()),
            cancel: std::env::var("RAYWEFT_TEST_CANCEL").ok(),
            navigate: std::env::var_os("RAYWEFT_TEST_NAVIGATE").is_some(),
            background: std::env::var_os("RAYWEFT_TEST_BACKGROUND").is_some(),
            pressure: std::env::var_os("RAYWEFT_TEST_PRESSURE").is_some(),
            ..Self::default()
        }
    }

    pub fn started(&mut self, view: &Viewport, presents: u32) {
        if self.background {
            self.presents = presents;
            view.window.set_minimized(true);
        }
    }

    pub fn presented(&mut self, view: &Viewport) -> Result<()> {
        let Some(probe) = &mut self.progress else {
            return Ok(());
        };
        let Some(since) = probe.pending.take() else {
            return Ok(());
        };
        let shown = view
            .panel
            .as_ref()
            .context("缺少进度面板")?
            .photo
            .page_progress;
        ensure!(
            shown == view.session.page_progress(),
            "窗口进度滞后于时间片末次提交"
        );
        // 若先等到完整版本，此次更新已被成片取代，不算一次分块读数。
        if matches!(
            shown,
            Some(crate::render_session::PageProgress::Rendering { .. })
        ) {
            probe.waits.push(since.elapsed());
        }
        Ok(())
    }

    pub fn after_submission(
        &mut self,
        view: &mut Viewport,
        camera: &mut rayweft_view::camera::Orbit,
    ) {
        if let Some(probe) = &mut self.progress {
            probe.submitted(view);
        }
        if !self.navigate && self.cancel.is_none() && !self.background {
            return;
        }
        let Some(job) = view.shot.as_ref().map(|active| &active.job) else {
            return;
        };
        if self.background && job.done > 0 && self.resumed.is_none() {
            view.panel.as_mut().expect("冒烟面板").photo.paused = true;
        }
        use crate::render_session::PageProgress;
        let stage = view.session.page_progress();
        let ready = match stage {
            Some(PageProgress::Training(done)) => done >= 11,
            Some(PageProgress::Rendering { done, .. }) => done > 0,
            Some(PageProgress::Enhancing { .. }) => true,
            None => job.done >= 11,
        };
        if ready && std::mem::take(&mut self.navigate) {
            camera.rotate(30., 12.);
        }
        let cancel = match self.cancel.as_deref() {
            Some("page") => {
                matches!(stage, Some(PageProgress::Rendering { done, total, .. }) if done > 0 && done < total)
            }
            Some(_) => ready,
            None => false,
        };
        if cancel {
            println!("photo_cancel_stage={stage:?}");
            self.cancelled = true;
            view.panel.as_mut().expect("冒烟面板").photo.cancel = true;
        }
    }

    // 让真实事件循环进入等待，定时唤醒后比较时钟和版本，不阻塞主线程。
    pub fn after_slice(&mut self, view: &mut Viewport, running: bool) -> Result<Option<Instant>> {
        if let Some(probe) = &mut self.progress {
            probe.max_slice = probe.max_slice.max(std::mem::take(&mut probe.submissions));
        }
        if self.pressure && !self.blocked && view.writer.full() {
            let third = &view.shot.as_ref().context("缺少第三张任务")?.job;
            ensure!(
                !running && third.sequence() == (3, 3) && third.done == 0,
                "保存背压失效"
            );
            let audit = view.audit.as_mut().context("背压测试须开启实窗审计")?;
            ensure!(audit.delayed.len() == 2, "编码器未按计划停在首读前");
            for tx in audit.delayed.drain(..) {
                tx.send(()).context("写入线程提前退出")?;
            }
            println!("photo_backpressure=waiting queued=2 next=3 step=0");
            self.blocked = true;
        }
        if !self.background || self.resumed.is_some() {
            return Ok(None);
        }
        let job = &view.shot.as_ref().context("暂停前出图已终止")?.job;
        if job.done == 0 {
            return Ok(None);
        }
        let stamp = view.session.latest()?.stamp;
        let ms = job.progress().0;
        let now = Instant::now();
        let (start, frozen, elapsed) = *self.pause.get_or_insert((now, stamp, ms));
        ensure!(
            view.window.is_minimized() == Some(true),
            "测试窗口没有最小化"
        );
        ensure!(
            !running && stamp == frozen && ms == elapsed && job.done == stamp.step,
            "暂停中任务或时钟前进"
        );
        let deadline = start + Duration::from_millis(400);
        if now >= deadline {
            println!(
                "photo_paused_ms={} frozen_ms={ms} stamp={stamp:?}",
                start.elapsed().as_millis()
            );
            view.panel.as_mut().context("无摄影面板")?.photo.paused = false;
            self.resumed = Some(stamp);
        }
        Ok(Some(deadline))
    }

    pub fn encoded(&mut self, view: &Viewport, stamp: Stamp, presents: u32) -> Result<()> {
        if let Some(probe) = &mut self.progress {
            probe.report(stamp)?;
        }
        if self.pressure {
            ensure!(self.blocked, "未形成写入背压");
        }
        if self.background {
            let old = self.resumed.context("没有执行暂停和继续")?;
            ensure!(
                view.window.is_minimized() == Some(true) && self.presents == presents,
                "后台发生呈现"
            );
            ensure!(
                stamp.task == old.task
                    && stamp.step > old.step
                    && stamp.version > old.version
                    && stamp.complete
                    && view.session.latest()?.stamp == stamp,
                "文件与后台终版不符"
            );
            println!("photo_minimized_encoded={stamp:?} presents=0");
            self.restored = true;
            view.window.set_minimized(false);
        }
        Ok(())
    }
}
