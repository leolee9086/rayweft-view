//! 在按钮点击时冻结机位和设置；等对话框期间场景有变，要求重新发起。
use super::{App, Context, Request, Result, Settings, Target, ensure};
use crate::render_session::FrozenView;

struct Plan {
    scene: u64,
    physical: bool,
    settings: Settings,
    size: [u32; 2],
    views: Vec<FrozenView>,
}

impl Plan {
    fn start(self, app: &mut App, targets: Vec<Target>) -> Result<()> {
        let model = app.active.as_mut().context("等待文档")?;
        let view = app.view.as_mut().context("等待视口")?;
        ensure!(
            view.enabled && view.trace.is_some() && view.shot.is_none(),
            "出图状态已变化，请重新选择"
        );
        ensure!(
            view.session.scene_version() == self.scene,
            "等待期间场景已编辑，请按新场景重新出图"
        );
        let panel = view.panel.as_mut().context("摄影控制器已关闭")?;
        let job = app.photography.schedule(
            &view.session,
            self.size,
            self.settings,
            self.views,
            targets,
        )?;
        let active = model.activate_shot(job, self.physical, view.trace.as_deref())?;
        panel.photo.paused = false;
        panel.photo.cancel = false;
        panel.photo.open_cuts = 0;
        panel.photo.preparing = active.preparing();
        panel.photo.sequence = active.job.sequence();
        panel.photo.status.clear();
        panel.photo.progress = Some(active.job.progress());
        view.shot = Some(active);
        view.window.request_redraw();
        app.windows.refresh("photo");
        Ok(())
    }
}

impl App {
    pub(crate) fn panel_output(&mut self, key: &str) {
        use crate::panel::ToolExport;
        let Some(view) = &mut self.view else { return };
        let Some(panel) = &mut view.panel else { return };
        match key {
            "photo" if std::mem::take(&mut panel.photo.start) => {
                let size = view.window.inner_size();
                if let Err(error) = self.photo_dialog([size.width, size.height]) {
                    self.photo_error(error);
                }
            }
            "tools" => match panel.tools.export.take() {
                Some(ToolExport::Svg) => {
                    if let Some(model) = &self.active {
                        self.save_svg_dialog(model.id);
                    } else {
                        self.svg_message("请先打开模型".into(), false);
                    }
                }
                Some(ToolExport::Linear) => {
                    if let Err(e) = self.export_hdr_dialog() {
                        self.hdr_message(format!("无法导出：{e:#}"));
                    }
                }
                None => {}
            },
            _ => {}
        }
    }

    fn photo_dialog(&mut self, size: [u32; 2]) -> Result<()> {
        let output = self.reserve_output()?;
        let model = self.active.as_mut().context("请先打开文档")?;
        let view = self.view.as_ref().context("等待视口")?;
        let panel = view.panel.as_ref().context("等待摄影面板")?;
        ensure!(
            view.enabled
                && view.trace.is_some()
                && view.shot.is_none()
                && panel.photo.ready
                && !size.contains(&0),
            "出图状态已变化，请重新选择"
        );
        let settings = panel.photo.settings;
        let ext = settings.extension();
        let (request, views) = if panel.photo.batch {
            let views = FrozenView::batch(&mut model._document, model.camera)?;
            ensure!(!views.is_empty(), "没有机位");
            (
                Request::Batch {
                    settings,
                    count: views.len(),
                },
                views,
            )
        } else {
            (
                Request::file(ext, ext, format!("render.{ext}")),
                vec![FrozenView::current(&model._document.world, model.camera)?],
            )
        };
        let plan = Plan {
            views,
            settings,
            size,
            scene: view.session.scene_version(),
            physical: panel.photo.physical_clips,
        };
        output.choose_output(self, request, move |app, reply| {
            if let Err(e) = reply.and_then(|choice| match choice {
                Some(targets) => plan.start(app, targets),
                None => Ok(()),
            }) {
                app.photo_error(e);
            }
        })
    }

    pub(crate) fn photo_error(&mut self, error: anyhow::Error) {
        let text = format!("无法出图：{error:#}");
        if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
            panel.photo.status = text.clone();
        }
        self.file_error(text);
        self.windows.refresh("photo");
    }

    fn export_hdr_dialog(&self) -> Result<()> {
        // 持有点击时的不可变封版，选择过程里的新帧不会偷偷换掉要导出的画面。
        let output = self.reserve_output()?;
        let id = self.active.as_ref().context("等待模型")?.id;
        let view = self.view.as_ref().context("等待视口")?;
        ensure!(
            view.enabled
                && view.trace.is_some()
                && view.panel.as_ref().is_some_and(|p| p.tools.hdr_ready),
            "线性成片尚未就绪"
        );
        let frame = view.session.latest()?.clone();
        frame.ensure_ready()?;
        ensure!(frame.has_hdr(), "此帧没有线性成片");
        output.choose_file(
            self,
            Request::file("线性 OpenEXR", "exr", "view.exr"),
            move |app, reply| {
                let result = reply.and_then(|choice| {
                    let Some(target) = choice else {
                        return Ok(None);
                    };
                    let msg = format!("正在写入 {}", target.path().display());
                    app.view
                        .as_mut()
                        .context("等待视口")?
                        .writer
                        .export(id, &frame, target)?;
                    Ok(Some(msg))
                });
                match result {
                    Ok(None) => {}
                    Ok(Some(message)) => app.hdr_message(message),
                    Err(e) => app.hdr_message(format!("无法开始写入：{e:#}")),
                }
            },
        )
    }

    pub(crate) fn hdr_message(&mut self, message: String) {
        if let Some(view) = &mut self.view {
            if let Some(panel) = &mut view.panel {
                panel.tools.hdr_message = Some(message);
            }
            view.window.request_redraw();
        }
        self.windows.refresh("tools");
    }
}
