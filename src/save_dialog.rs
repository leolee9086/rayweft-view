//! 桌面保存的两段式调度：STA 线程只与系统和文件系统交互；
//! 事件线程收到结果后核对文档代次，再把目标交给对应的编码器。
use crate::{App, Message, photography::Settings};
use anyhow::{Context, Result, ensure};
use rayweft_output::{Decision, Selection, Target};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

mod native;
mod photo;
#[cfg(test)]
mod tests;

pub(crate) struct Input {
    pub label: &'static str,
    pub extensions: Vec<&'static str>,
}

pub(crate) enum Request {
    File {
        label: &'static str,
        extension: &'static str,
        name: String,
    },
    Batch {
        settings: Settings,
        count: usize,
    },
}

impl Request {
    pub fn file(label: &'static str, extension: &'static str, name: impl Into<String>) -> Self {
        Self::File {
            label,
            extension,
            name: name.into(),
        }
    }

    fn paths(&self, mut choice: PathBuf) -> Result<Vec<PathBuf>> {
        match self {
            Self::File { extension, .. } => {
                if choice.extension().is_none() {
                    ensure!(choice.set_extension(extension), "缺少文件名");
                }
                ensure!(
                    choice
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case(extension)),
                    "请选择 .{extension} 文件，未改写所选后缀"
                );
                Ok(vec![choice])
            }
            Self::Batch { settings, count } => Ok(settings.batch_paths(&choice, *count)),
        }
    }
}

trait Picker {
    fn pick(&mut self) -> Result<Option<PathBuf>>;
    fn confirm(&mut self, files: &[&Path]) -> Result<Decision>;
}

fn choose(request: &Request, picker: &mut impl Picker) -> Result<Option<Vec<Target>>> {
    while let Some(path) = picker.pick()? {
        let paths = request.paths(path)?;
        match Target::select(paths, |files| picker.confirm(files))? {
            Selection::Ready(targets) => return Ok(Some(targets)),
            Selection::Cancel => break,
            Selection::Reselect => continue,
        }
    }
    Ok(None)
}

/// 在同一程序实例内只允许一个选择流程。事件队列关闭、线程启动失败或
/// 回调因文档切换被丢弃时，许可随闭包释放；绝不在主线程 join 选择器。
pub(crate) struct Dialogs(Arc<tokio::sync::Semaphore>);

impl Default for Dialogs {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(1)))
    }
}

type Reply = Result<Option<Vec<Target>>>;

impl Dialogs {
    pub(crate) fn close(&self) {
        self.0.close();
    }
    fn start<T: Send + 'static>(
        &self,
        pick: impl FnOnce() -> Result<T> + Send + 'static,
        respond: impl FnOnce(Result<T>, tokio::sync::OwnedSemaphorePermit) + Send + 'static,
    ) -> Result<()> {
        let permit = self
            .0
            .clone()
            .try_acquire_owned()
            .context("请先完成已打开的文件选择")?;
        std::thread::Builder::new()
            .name("file-dialog-sta".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(pick))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("文件对话框异常退出")));
                respond(result, permit);
            })
            .context("无法启动文件对话框")?;
        Ok(())
    }
}

impl App {
    pub(crate) fn choose_output(
        &self,
        request: Request,
        receive: impl FnOnce(&mut App, Reply) + Send + 'static,
    ) -> Result<()> {
        self.active.as_ref().context("请先打开模型")?;
        self.dialog(move || native::show(request), receive)
    }

    pub(crate) fn choose_input(
        &self,
        input: Input,
        receive: impl FnOnce(&mut App, Result<Option<PathBuf>>) + Send + 'static,
    ) -> Result<()> {
        self.dialog(move || native::open(input), receive)
    }

    pub(crate) fn open_dialog(&self, sky_only: bool) -> Result<()> {
        let mut extensions = vec!["hdr", "exr"];
        if !sky_only {
            extensions.extend(self.importer.extensions());
        }
        let label = if sky_only {
            "全景天球"
        } else {
            "模型或全景"
        };
        self.choose_input(Input { label, extensions }, |app, reply| match reply {
            Ok(Some(path)) => app.open(path),
            Ok(None) => {}
            Err(e) => app.file_error(format!("打开失败：{e:#}")),
        })
    }

    fn dialog<T: Send + 'static>(
        &self,
        pick: impl FnOnce() -> Result<T> + Send + 'static,
        receive: impl FnOnce(&mut App, Result<T>) + Send + 'static,
    ) -> Result<()> {
        ensure!(!self.loading, "请等待场景就绪");
        let origin = self.file_origin();
        let proxy = self.proxy.clone();
        self.files.dialogs.start(pick, move |reply, permit| {
            let _ = proxy.send_event(Message::Execute(Box::new(move |app| {
                drop(permit);
                if origin.current(app.file_origin(), app.loading) {
                    receive(app, reply);
                }
            })));
        })
    }

    pub(crate) fn choose_file(
        &self,
        request: Request,
        receive: impl FnOnce(&mut App, Result<Option<Target>>) + Send + 'static,
    ) -> Result<()> {
        self.choose_output(request, move |app, reply| {
            let result = reply.and_then(|targets| {
                targets
                    .map(|mut targets| {
                        ensure!(targets.len() == 1, "单文件请求的目标数量不符");
                        Ok(targets.remove(0))
                    })
                    .transpose()
            });
            receive(app, result);
        })
    }
}
