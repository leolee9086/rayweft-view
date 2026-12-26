//! 组合根持有一个文件服务。模型读取、普通读取、编码分别限流，避免大任务
//! 占满交互通道。所有后台工作只交数据；只有事件线程可以改文档和面板。
use crate::{App, Message};
use anyhow::{Context as _, Result};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use std::{convert::Infallible, sync::Arc};
use tokio::{runtime::Handle, sync::Semaphore};

mod material;
const WRITE_LIMIT: u32 = 2;

pub(crate) struct FilePlugin;
impl Plugin for FilePlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _service = ctx.provide(Arc::new(Files::new(Handle::current())))?;
        Ok(())
    }
}

pub(crate) struct Files {
    runtime: Handle,
    models: Arc<Semaphore>,
    reads: Arc<Semaphore>,
    writes: Arc<Semaphore>,
    #[cfg(windows)]
    pub(crate) dialogs: crate::save_dialog::Dialogs,
}

impl Service for Files {
    const NAME: &'static str = "rayweft/files/v1";
}

#[derive(Clone, Copy)]
pub(crate) enum Lane {
    Model,
    ModelOutput,
    Read,
    Write,
}

impl Files {
    fn new(runtime: Handle) -> Self {
        Self {
            runtime,
            models: Arc::new(Semaphore::new(1)),
            reads: Arc::new(Semaphore::new(4)),
            writes: Arc::new(Semaphore::new(WRITE_LIMIT as usize)),
            #[cfg(windows)]
            dialogs: Default::default(),
        }
    }

    /// 事件循环退出后再排空已接收的写盘任务。只等待写入持有的许可，
    /// 不等待选择器、普通解码或可能永不返回的标准输入。
    pub(crate) async fn drain(&self) {
        self.models.close();
        self.reads.close();
        #[cfg(windows)]
        self.dialogs.close();
        if let Ok(_all) = self.writes.acquire_many(WRITE_LIMIT).await {
            self.writes.close();
        }
    }

    /// 许可跟随实际工作，不能因为请求方退出就提前归还。队列满时告知调用者重试，
    /// 不在后台积压无限份导出快照。成功入队与写盘成功是两个不同的结果。
    fn launch<T: Send + 'static>(
        &self,
        lane: Lane,
        work: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<tokio::task::JoinHandle<Result<T>>> {
        let slots = match lane {
            Lane::Model | Lane::ModelOutput => &self.models,
            Lane::Read => &self.reads,
            Lane::Write => &self.writes,
        };
        // 无窗口导出在同一个任务中重建模型并写文件，两个预算都要计入。
        let output = matches!(lane, Lane::ModelOutput)
            .then(|| self.writes.clone().try_acquire_owned())
            .transpose()
            .context("文件写入已满或已关闭")?;
        let permit = slots
            .clone()
            .try_acquire_owned()
            .context("文件任务已满，请稍后重试")?;
        Ok(self.runtime.spawn_blocking(move || {
            let _permits = (permit, output);
            work()
        }))
    }

    /// 自动化只能新建。先在后台检查同名，再轮询场景快照，等待事件时不持有文件许可。
    /// 预检不占名；交给编码器的仍是同一个禁止覆盖的目标，抢名由实际发布裁决。
    pub(crate) async fn export_new<S: Send + 'static, T: Send + 'static>(
        &self,
        path: std::path::PathBuf,
        snapshot: impl Future<Output = Result<S>>,
        publish: impl FnOnce(S, &rayweft_output::Target) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        anyhow::ensure!(path.is_absolute(), "请使用绝对路径");
        let target = self
            .run(Lane::Read, move || rayweft_output::Target::new_file(path))
            .await?;
        let data = snapshot.await?;
        self.run(Lane::Write, move || publish(data, &target)).await
    }

    pub async fn run<T: Send + 'static>(
        &self,
        lane: Lane,
        work: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.launch(lane, work)?
            .await
            .context("文件工作线程异常退出")?
    }

    pub fn dispatch<T: Send + 'static>(
        &self,
        lane: Lane,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(Result<T>) + Send + 'static,
    ) -> Result<()> {
        let job = self.launch(lane, work)?;
        self.runtime.spawn(async move {
            done(job.await.context("文件工作线程异常退出").and_then(|v| v));
        });
        Ok(())
    }
}

/// 一个反馈位置只归属于最近一次正式提交。凭据只决定反馈显示，不撤销写入。
#[derive(Default)]
pub(crate) struct Receipts {
    #[cfg(windows)]
    pub(crate) tree: Slot,
    #[cfg(windows)]
    pub(crate) material: Slot,
    pub(crate) capture: Slot,
}

#[derive(Default)]
pub(crate) struct Slot(std::cell::Cell<u64>);
impl Slot {
    /// 票号随回调送回，未进队的申请不会取代上一份真实回执。
    pub(crate) fn submit(&self, enqueue: impl FnOnce(u64) -> Result<()>) -> Result<()> {
        let next = self.0.get() + 1;
        enqueue(next)?;
        self.0.set(next);
        Ok(())
    }
    /// 旧成功不能把新状态倒回去，但写入失败即使迟到也要交给调用方。
    pub(crate) fn accepts<T>(&self, id: u64, reply: &Result<T>) -> bool {
        reply.is_err() || self.0.get() == id
    }
}

/// 文档编号保护切换，载入代次保护同一文档的追加、重建与中途失败。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    document: Option<u64>,
    generation: u64,
}
impl Origin {
    pub(crate) fn new(document: Option<u64>, generation: u64) -> Self {
        Self {
            document,
            generation,
        }
    }

    pub(crate) fn current(self, now: Self, loading: bool) -> bool {
        !loading && self == now
    }
}

pub(crate) fn save_png(path: &std::path::Path, img: image::RgbaImage) -> Result<()> {
    publish_png(&rayweft_output::Target::new_file(path)?, img)
}

pub(crate) fn publish_png(target: &rayweft_output::Target, img: image::RgbaImage) -> Result<()> {
    target.publish(|file| encode_png(file, &img))
}

fn encode_png(file: &mut std::fs::File, image: &image::RgbaImage) -> Result<()> {
    use std::io::Write;
    let mut out = std::io::BufWriter::new(file);
    image.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.flush()?)
}

fn save_capture(
    source: &std::path::Path,
    image: image::RgbaImage,
    now: std::time::SystemTime,
) -> Result<std::path::PathBuf> {
    // 毫秒只用于方便辨认文件，唯一性由输出插件在真正落盘时保证。
    let tick = now.duration_since(std::time::UNIX_EPOCH)?.as_millis();
    let alternatives = (0u32..).map(|n| {
        if n == 0 {
            source.with_extension(format!("rayweft-{tick}.png"))
        } else {
            source.with_extension(format!("rayweft-{tick}-{n}.png"))
        }
    });
    rayweft_output::publish_available(source.with_extension("rayweft.png"), alternatives, |file| {
        encode_png(file, &image)
    })
}

impl App {
    pub(crate) fn queue_capture(
        &self,
        source: std::path::PathBuf,
        image: image::RgbaImage,
    ) -> Result<()> {
        let task = self.status.begin("保存截屏");
        self.receipts.capture.submit(|ticket| {
            self.file_work(
                Lane::Write,
                move || save_capture(&source, image, std::time::SystemTime::now()),
                move |app, reply| {
                    drop(task);
                    if !app.receipts.capture.accepts(ticket, &reply) {
                        return;
                    }
                    match reply {
                        Ok(path) => {
                            if let Some(w) = &app.window {
                                use crate::window_group::InstanceTitle;
                                w.set_instance_title(&format!("已保存 {}", path.display()));
                            }
                        }
                        Err(err) => app.file_error(format!("保存截屏失败：{err:#}")),
                    }
                },
            )
        })
    }

    pub(crate) fn file_origin(&self) -> Origin {
        Origin::new(self.active.as_ref().map(|m| m.id), self.generation)
    }

    pub(crate) fn document_queue(&self) -> DocumentQueue {
        DocumentQueue {
            files: self.files.clone(),
            proxy: self.proxy.clone(),
            origin: self.file_origin(),
        }
    }

    pub(crate) fn file_work<T: Send + 'static>(
        &self,
        lane: Lane,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        receive: impl FnOnce(&mut App, Result<T>) + Send + 'static,
    ) -> Result<()> {
        self.document_queue().dispatch(lane, work, receive)
    }

    /// 应用级偏好不随文档切换失效。与文档工作共用异常处理和回执通道。
    pub(crate) fn app_file_work<T: Send + 'static>(
        &self,
        lane: Lane,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        receive: impl FnOnce(&mut App, Result<T>) + Send + 'static,
    ) -> Result<()> {
        self.files.post(&self.proxy, lane, work, receive)
    }
}

impl Files {
    fn post<T: Send + 'static>(
        &self,
        proxy: &winit::event_loop::EventLoopProxy<Message>,
        lane: Lane,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        receive: impl FnOnce(&mut App, Result<T>) + Send + 'static,
    ) -> Result<()> {
        let proxy = proxy.clone();
        self.dispatch(lane, work, move |reply| {
            if let Err(error) = &reply {
                eprintln!("文件任务失败：{error:#}");
            }
            let _ = proxy.send_event(Message::Execute(Box::new(move |app| {
                receive(app, reply);
            })));
        })
    }
}

/// 提交前截取事件投递所需的最小上下文。调用方可同时独占一行 ECS 数据，
/// 将“受理成功”和“交接令牌”置于同一次事件中，不需要再次借用整个 App。
pub(crate) struct DocumentQueue {
    files: Arc<Files>,
    proxy: winit::event_loop::EventLoopProxy<Message>,
    origin: Origin,
}

impl DocumentQueue {
    pub(crate) fn dispatch<T: Send + 'static>(
        self,
        lane: Lane,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        receive: impl FnOnce(&mut App, Result<T>) + Send + 'static,
    ) -> Result<()> {
        let origin = self.origin;
        self.files.post(&self.proxy, lane, work, move |app, reply| {
            if origin.current(app.file_origin(), app.loading) {
                receive(app, reply);
            }
        })
    }
}

#[cfg(test)]
mod tests;
