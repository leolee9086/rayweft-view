//! 在同一个有界写入线程消费封版快照。完成通知才表示文件已发布；窗口无需等待压缩。
use super::{RenderResult, Shot, Stamp};
use anyhow::{Context, Result, ensure};
use rayweft_output::Target;
use std::{
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    thread::{Builder, JoinHandle},
};

// 一份正在写，一份等待。不给长批次无限持有 GPU 槽或磁盘底片的机会。
const LIMIT: usize = 2;

struct Job {
    result: RenderResult,
    target: Target,
    linear: bool,
    tool: bool,
    document: u64,
    epoch: u64,
    // 仅实窗审计：故意把编码器的首次读取推迟到新版本发布后。
    gate: Option<Receiver<()>>,
}

pub(crate) struct Receipt {
    pub document: u64,
    epoch: u64,
    pub stamp: Stamp,
    pub tool: bool,
    pub message: String,
    pub failed: bool,
}

impl Job {
    fn write(&self) -> Result<()> {
        if let Some(gate) = &self.gate {
            gate.recv().context("验收取消，未读取旧版")?;
        }
        if self.linear {
            self.result.publish_linear(&self.target)
        } else {
            self.result.publish_png(&self.target)
        }
    }
    fn finish(self) -> Receipt {
        let stamp = self.result.stamp;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.write()))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("写入线程异常")));
        let failed = outcome.is_err();
        let status = match outcome {
            Ok(()) => "已保存".to_string(),
            Err(err) => format!("写盘失败：{err:#}"),
        };
        let message = format!(
            "任务 {} · 版本 {} · 新增 {} 帧，同机位累计 {} 帧 · {}：{}",
            stamp.task,
            stamp.version,
            stamp.step,
            stamp.accumulated,
            status,
            self.target.path().display()
        );
        if failed {
            eprintln!("photo_error={message}");
        } else {
            println!("photo={message}");
        }
        Receipt {
            document: self.document,
            epoch: self.epoch,
            stamp,
            tool: self.tool,
            failed,
            message,
        }
    }
}

pub(crate) struct Writer {
    tx: Option<SyncSender<Job>>,
    worker: Option<JoinHandle<()>>,
    pending: usize,
    epoch: u64,
    tool_pending: bool,
}

impl Writer {
    pub fn new(notify: impl Fn(Receipt) + Send + 'static) -> Result<Self> {
        let (tx, rx) = sync_channel::<Job>(LIMIT);
        let worker = Builder::new().name("result-writer".into()).spawn(move || {
            for job in rx {
                notify(job.finish());
            }
        })?;
        Ok(Self {
            tx: Some(tx),
            worker: Some(worker),
            pending: 0,
            epoch: 0,
            tool_pending: false,
        })
    }
    pub fn full(&self) -> bool {
        self.pending >= LIMIT
    }
    pub fn busy(&self) -> bool {
        self.pending != 0
    }
    /// 追加模型可能保留原文档编号；保留总配额，仅撤销旧反馈的归属。
    pub fn reset_document(&mut self) {
        self.epoch += 1;
        self.tool_pending = false;
    }
    pub fn acknowledge(&mut self, receipt: &Receipt) -> bool {
        self.pending -= 1;
        if receipt.epoch != self.epoch {
            return false;
        }
        if receipt.tool {
            self.tool_pending = false;
        }
        true
    }
    fn enqueue(&mut self, job: Job) -> Result<()> {
        ensure!(!self.full(), "前两张成片正在写入，请稍后重试");
        let tool = job.tool;
        ensure!(!tool || !self.tool_pending, "上一份线性成片正在写入");
        self.tx
            .as_ref()
            .context("写入队列已关闭")?
            .try_send(job)
            .map_err(|_| anyhow::anyhow!("成片写入线程不可用"))?;
        self.pending += 1;
        self.tool_pending |= tool;
        Ok(())
    }
    pub fn photo(
        &mut self,
        document: u64,
        shot: &Shot,
        result: &RenderResult,
        gate: Option<Receiver<()>>,
    ) -> Result<()> {
        let stamp = result.stamp;
        ensure!(
            stamp.complete && stamp.task == shot.request.id && stamp.step == shot.done,
            "成片版本与出图请求不符"
        );
        self.enqueue(Job {
            result: result.clone(),
            target: shot.target.clone(),
            linear: shot.settings.exr,
            tool: false,
            document,
            epoch: self.epoch,
            gate,
        })
    }
    pub fn export(&mut self, document: u64, result: &RenderResult, target: Target) -> Result<()> {
        result.ensure_ready()?;
        ensure!(result.has_hdr(), "该版本不提供线性成片");
        self.enqueue(Job {
            result: result.clone(),
            target,
            linear: true,
            tool: true,
            document,
            epoch: self.epoch,
            gate: None,
        })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // 退出先关闭入口，再等最后一张实际发布，不可因事件循环已结束而丢弃写入。
        drop(self.tx.take());
        if self
            .worker
            .take()
            .is_some_and(|handle| handle.join().is_err())
        {
            eprintln!("成片写入线程退出异常");
        }
    }
}
