//! 在同一个有界写入线程消费封版快照。完成通知才表示文件已发布；窗口无需等待压缩。
//! 全景的六个面也在这里凑齐：每面只读一次已封版底片，第六面到达后才重投影成 2:1 成片。
use super::{RenderResult, Shot, Stamp, panorama};
use anyhow::{Context, Result, ensure};
use rayweft_output::Target;
use std::{
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    thread::{Builder, JoinHandle},
};

// 一份正在写，一份等待。不给长批次无限持有 GPU 槽或磁盘底片的机会。
const LIMIT: usize = 2;

/// 一个全景面：序号、成片画幅与每面边长。有值时本面不单独落盘。
#[derive(Clone, Copy)]
struct Face {
    index: usize,
    equirect: [u32; 2],
    side: u32,
}

/// 写入线程私有的全景底片：只属于一个任务，最多六张面，随后立即释放。
struct Faces {
    equirect: [u32; 2],
    side: u32,
    linear: bool,
    target: Target,
    hdr: Vec<Vec<f32>>,
    display: Vec<Vec<u8>>,
}

struct Job {
    result: RenderResult,
    target: Target,
    linear: bool,
    tool: bool,
    document: u64,
    epoch: u64,
    // 仅实窗审计：故意把编码器的首次读取推迟到新版本发布后。
    gate: Option<Receiver<()>>,
    panorama: Option<Face>,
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
    fn write(&self, faces: &mut Option<Faces>) -> Result<()> {
        if let Some(gate) = &self.gate {
            gate.recv().context("验收取消，未读取旧版")?;
        }
        if let Some(face) = &self.panorama {
            return self.write_face(*face, faces);
        }
        if self.linear {
            self.result.publish_linear(&self.target)
        } else {
            self.result.publish_png(&self.target)
        }
    }

    /// 每一面只读一次已封版底片；第六面到达后才重投影并发布 2:1 成片。
    fn write_face(&self, face: Face, state: &mut Option<Faces>) -> Result<()> {
        let [w, h] = self.result.size();
        ensure!(
            w == face.side && h == face.side,
            "全景面画幅与任务不符：{w}×{h}，应为 {}×{}",
            face.side,
            face.side
        );
        ensure!(face.index < panorama::FACE_COUNT, "全景面序号越界");
        if face.index == 0 {
            // 新任务从第一面开始：上一次未完成的底片直接作废。
            *state = Some(Faces {
                equirect: face.equirect,
                side: face.side,
                linear: self.linear,
                target: self.target.clone(),
                hdr: Vec::new(),
                display: Vec::new(),
            });
        }
        let pending = state.as_mut().context("全景面乱序到达：缺少第 1 面")?;
        ensure!(
            pending.equirect == face.equirect
                && pending.side == face.side
                && pending.linear == self.linear,
            "全景面来自不同任务"
        );
        ensure!(
            pending.target.path() == self.target.path(),
            "全景保存位置不一致"
        );
        let count = pending.hdr.len() + pending.display.len();
        ensure!(count == face.index, "全景面乱序到达");
        if self.linear {
            pending.hdr.push(self.result.read_linear_rgba()?);
        } else {
            pending.display.push(self.result.read_display_bgra()?);
        }
        if count + 1 < panorama::FACE_COUNT {
            return Ok(());
        }
        let done = state.take().context("全景合成状态丢失")?;
        let metadata = serde_json::json!({
            "panorama": {
                "projection": "equirectangular",
                "width": done.equirect[0],
                "height": done.equirect[1],
                "face_size": done.side,
                "faces": panorama::FACE_NAMES,
                "forward": "camera-horizontal",
            }
        })
        .to_string();
        done.target.publish(|file| {
            if done.linear {
                let faces: Vec<_> = done.hdr.iter().map(Vec::as_slice).collect();
                crate::render_session::equirect_exr(
                    file,
                    done.equirect,
                    done.side,
                    &faces,
                    metadata,
                )
            } else {
                let faces: Vec<_> = done.display.iter().map(Vec::as_slice).collect();
                crate::render_session::equirect_png(
                    file,
                    done.equirect,
                    done.side,
                    &faces,
                    metadata,
                )
            }
        })
    }

    fn finish(self, faces: &mut Option<Faces>) -> Receipt {
        let stamp = self.result.stamp;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.write(faces)))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("写入线程异常")));
        let failed = outcome.is_err();
        if failed {
            // 任何一面失败都不留下半套底片，下一次从第一面重新开始。
            *faces = None;
        }
        let status = match outcome {
            Ok(()) => "已保存".to_string(),
            Err(err) => format!("写盘失败：{err:#}"),
        };
        let message = if let Some(face) = &self.panorama {
            let label = format!(
                "全景第 {}/{} 面（{}）",
                face.index + 1,
                panorama::FACE_COUNT,
                panorama::FACE_NAMES[face.index]
            );
            if failed {
                format!("任务 {} · {label}失败 · {status}", stamp.task)
            } else if face.index + 1 < panorama::FACE_COUNT {
                format!("任务 {} · {label}已积分，继续下一面", stamp.task)
            } else {
                format!(
                    "任务 {} · 版本 {} · {label}完成 · {status}：{}",
                    stamp.task,
                    stamp.version,
                    self.target.path().display()
                )
            }
        } else {
            format!(
                "任务 {} · 版本 {} · 新增 {} 帧，同机位累计 {} 帧 · {}：{}",
                stamp.task,
                stamp.version,
                stamp.step,
                stamp.accumulated,
                status,
                self.target.path().display()
            )
        };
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
    tx: Option<SyncSender<Option<Job>>>,
    worker: Option<JoinHandle<()>>,
    pending: usize,
    epoch: u64,
    tool_pending: bool,
}

impl Writer {
    pub fn new(notify: impl Fn(Receipt) + Send + 'static) -> Result<Self> {
        // 任务数仍受 LIMIT 限制；额外的槽只用于按入队顺序释放未凑齐的底片。
        let (tx, rx) = sync_channel::<Option<Job>>(LIMIT + 1);
        let worker = Builder::new().name("result-writer".into()).spawn(move || {
            let mut faces = None;
            for job in rx {
                let Some(job) = job else {
                    faces = None;
                    continue;
                };
                // 独立 HDR 导出可以穿插在全景面之间，不得清掉正在收集的全景。
                if !job.tool && job.panorama.is_none() {
                    faces = None;
                }
                notify(job.finish(&mut faces));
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
    /// 放弃未凑齐的全景面（换文档、取消或失败时调用），不触碰已入队的成片。
    pub fn clear_panorama(&mut self) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(None);
        }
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
        self.clear_panorama();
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
            .try_send(Some(job))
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
        // 全景按面序号凑齐；面与面之间不共享任务号，只共享成片画幅与面边长。
        let panorama = shot.panorama.map(|pano| Face {
            index: shot.sequence().0 - 1,
            equirect: pano.equirect,
            side: pano.side,
        });
        self.enqueue(Job {
            result: result.clone(),
            target: shot.target.clone(),
            linear: shot.settings.exr,
            tool: false,
            document,
            epoch: self.epoch,
            gate,
            panorama,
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
            panorama: None,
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
