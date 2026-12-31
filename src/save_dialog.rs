//! 桌面保存的两段式调度：STA 线程只与系统和文件系统交互；
//! 事件线程收到结果后核对文档代次，再把目标交给对应的编码器。
use crate::{App, Message, photography::Settings};
use anyhow::{Context, Result, ensure};
use rayweft_output::{Candidates, Decision, Selection, Target};
use std::path::{Path, PathBuf};

mod lease;
pub(crate) use lease::Dialogs;
use lease::Reservation;
mod native;
mod photo;
#[cfg(test)]
mod tests;

pub(crate) struct Input {
    pub label: &'static str,
    /// 扩展名来自可插拔的导入器，选择器在系统对话框结束前持有这些字符串。
    pub extensions: Vec<String>,
}

impl Input {
    /// 系统筛选器的扩展名串：`*.usdz;*.mtlx`。扩展名由 `Input` 拥有，不借用导入器。
    pub(crate) fn spec(&self) -> String {
        self.extensions
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(";")
    }
}

pub(crate) enum Request {
    File {
        types: Vec<(&'static str, &'static str)>,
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
            types: vec![(label, extension)],
            name: name.into(),
        }
    }

    fn paths(&self, mut choice: PathBuf, index: usize) -> Result<Vec<PathBuf>> {
        match self {
            Self::File { types, .. } => {
                let &(_, extension) = types.get(index).context("保存格式序号无效")?;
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

// 目标不可用时没有“覆盖”选项，不向格式插件提供绕过检查的分支。
#[derive(Clone, Copy)]
enum Recovery {
    Reselect,
    Cancel,
}

trait Picker {
    fn pick(&mut self) -> Result<Option<PathBuf>>;
    fn type_index(&mut self) -> Result<usize> {
        Ok(0)
    }
    fn confirm(&mut self, files: &[&Path]) -> Result<Decision>;
    fn unavailable(&mut self, error: &anyhow::Error) -> Result<Recovery>;
}

type Reply = Result<Option<Vec<Target>>>;
type Handler<T> = Box<dyn FnOnce(&mut App, Result<T>) + Send>;
pub(crate) type Output = Reservation<Handler<Option<Vec<Target>>>>;

fn choose(request: &Request, picker: &mut impl Picker, live: &dyn Fn() -> bool) -> Reply {
    while live() {
        let Some(path) = picker.pick()? else { break };
        if !live() {
            break;
        }
        // 只允许重新选择目的地。系统选择或确认框本身失败时，把真实错误传回面板。
        // 重新选择时重新读取最终格式。先确定真实路径，再做同名检查和授权。
        let index = match request {
            Request::File { types, .. } if types.len() > 1 => picker.type_index()?,
            _ => 0,
        };
        let paths = request.paths(path, index)?;
        let candidates = match Candidates::inspect_while(paths, live) {
            Ok(Some(batch)) => batch,
            Ok(None) => break,
            Err(error) => {
                if !live() {
                    break;
                }
                match picker.unavailable(&error)? {
                    Recovery::Reselect => continue,
                    Recovery::Cancel => break,
                }
            }
        };
        // 查找同名文件可能等慢盘。撤回后不再发起新的系统调用。
        if !live() {
            break;
        }
        let selection = candidates.decide(|files| picker.confirm(files))?;
        match selection {
            Selection::Ready(targets) if live() => return Ok(Some(targets)),
            Selection::Ready(_) | Selection::Cancel => break,
            Selection::Reselect => continue,
        }
    }
    Ok(None)
}

impl<T: Send + 'static> Reservation<Handler<T>> {
    fn dialog(
        self,
        app: &App,
        pick: impl FnOnce(&dyn Fn() -> bool) -> Result<T> + Send + 'static,
        receive: Handler<T>,
    ) -> Result<()> {
        let origin = app.file_origin();
        let proxy = app.proxy.clone();
        self.start(pick, receive, move |reply, session| {
            let _ = proxy.send_event(Message::Execute(Box::new(move |app| {
                if let Some(receive) = session.take()
                    && origin.current(app.file_origin(), app.loading)
                {
                    receive(app, reply);
                }
            })));
        })
    }
}

impl Output {
    fn choose_output(
        self,
        app: &App,
        request: Request,
        receive: impl FnOnce(&mut App, Reply) + Send + 'static,
    ) -> Result<()> {
        self.dialog(
            app,
            move |live| native::show(request, live),
            Box::new(receive),
        )
    }

    pub(crate) fn choose_file(
        self,
        app: &App,
        request: Request,
        receive: impl FnOnce(&mut App, Result<Option<Target>>) + Send + 'static,
    ) -> Result<()> {
        self.choose_reviewed_file(app, request, Default::default(), receive)
    }

    /// 路径确定后才知道是否要写 USD 预览。在同一个系统对话框预留内征求同意。
    pub(crate) fn choose_reviewed_file(
        self,
        app: &App,
        request: Request,
        review: rayweft_view::archive::MaterialReview,
        receive: impl FnOnce(&mut App, Result<Option<Target>>) + Send + 'static,
    ) -> Result<()> {
        self.dialog(
            app,
            move |live| {
                let Some(targets) = native::show(request, live)? else {
                    return Ok(None);
                };
                let [target] = targets.as_slice() else {
                    anyhow::bail!("单文件请求的目标数量不符")
                };
                if native::confirm_materials(review.changes(target.path()), live)? {
                    Ok(Some(targets))
                } else {
                    Ok(None)
                }
            },
            Box::new(move |app, reply| {
                receive(app, reply.map(|targets| targets.and_then(|mut v| v.pop())));
            }),
        )
    }
}

impl App {
    /// 先取得唯一入口再冻结选区、七视图或机位；快照失败时预留自动归还。
    pub(crate) fn reserve_output(&self) -> Result<Output> {
        ensure!(!self.loading, "请等待场景就绪");
        self.active.as_ref().context("请先打开模型")?;
        self.files.dialogs.reserve()
    }

    pub(crate) fn choose_input(
        &self,
        input: Input,
        receive: impl FnOnce(&mut App, Result<Option<PathBuf>>) + Send + 'static,
    ) -> Result<()> {
        ensure!(!self.loading, "请等待场景就绪");
        self.files.dialogs.reserve()?.dialog(
            self,
            move |live| native::open(input, live),
            Box::new(receive),
        )
    }

    pub(crate) fn open_dialog(&self, sky_only: bool) -> Result<()> {
        let mut extensions = vec!["hdr".to_owned(), "exr".to_owned()];
        if !sky_only {
            extensions.extend(self.importer.extensions().map(str::to_owned));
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
}
