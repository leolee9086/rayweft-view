//! 仅 --smoke-rt 的硬件证据。读取真实交换链中已绘制、尚未加 UI 的场景层。
//! 该方向严格单向：这里可以消费成片，摄影和编码器不能消费交换链。
use crate::render_session::{RenderResult, Stamp};
use anyhow::{Context, Result, ensure};
use std::path::PathBuf;
use wgpu as w;

pub struct Audit {
    root: PathBuf,
    budget: u32,
    seen: Option<Stamp>,
    first: Option<RenderResult>,
    last: Option<RenderResult>,
    read_again: bool,
    delayed: Vec<std::sync::mpsc::Sender<()>>,
    pub switch: Option<PathBuf>,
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
            budget,
            seen: None,
            first: None,
            last: None,
            read_again: false,
            delayed: Vec::new(),
            switch: std::env::var_os("RAYWEFT_TEST_SWITCH_DOCUMENT").map(PathBuf::from),
        }))
    }

    // 阻塞写入器而非渲染器；测试必须证明首读发生在下一任务、四帧移动或换文档之后。
    pub fn delay(&mut self) -> std::sync::mpsc::Receiver<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.delayed.push(tx);
        rx
    }
    pub fn replaced(&self, current: &RenderResult) -> bool {
        self.last.as_ref().is_some_and(|old| {
            old.metadata()["plan"]["scene"] != current.metadata()["plan"]["scene"]
        })
    }
    pub fn release(&mut self, current: &RenderResult) -> Result<()> {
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
        if same && stamp.complete && !self.read_again {
            self.read_again = true;
            let image = crate::export::readback(device, queue, encoder, target)?;
            crate::save_png(&self.root.join("retained.png"), image)?;
            println!("audit_retained={}", result.metadata());
            return Ok(());
        }
        let initial = stamp.task == 0 && self.first.is_none() && stamp.accumulated == 128;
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

    /// 四次新帧足以绕过双槽缓存；旧图仍须等于最初读取的版本。
    pub fn verify(&self, current: &RenderResult, tick: u32) -> Result<()> {
        let old = self.last.as_ref().context("未发布任务终版")?;
        if tick <= 1 {
            ensure!(current.stamp == old.stamp, "终版未留在窗口");
            if tick == 1 {
                ensure!(self.read_again, "没有读取保留的实际场景层");
            }
        } else {
            ensure!(
                current.stamp.task == 0 && current.stamp.version > old.stamp.version,
                "移动镜头后未恢复实时积分"
            );
            if tick == 2 {
                ensure!(current.stamp.accumulated == 1, "新机位冒用了旧进度");
            }
        }
        if tick == 5 {
            self.first
                .as_ref()
                .context("缺少第一阶段")?
                .save_png(&self.root.join("first-after.png"))?;
            old.save_png(&self.root.join("final-after.png"))?;
            if old.has_hdr() {
                old.save_linear(&self.root.join("final-after.exr"))?;
            }
            println!("audit_moved={}", current.metadata());
        }
        Ok(())
    }
}
