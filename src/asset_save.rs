//! 在事件线程冻结导出快照；选择目的地与落盘分别由文件服务调度。
use super::{
    App, MaterialEdit,
    files::Lane,
    save_dialog::{Output, Request},
    window_group::InstanceTitle,
};
use anyhow::{Context as _, Result};
use rayweft_view::archive::Export;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Usdc,
    Usd,
    Usda,
    Usdz,
    Material,
}

impl Format {
    pub(crate) const MODELS: [Self; 4] = [Self::Usdc, Self::Usda, Self::Usdz, Self::Usd];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Usdc => "USDC  ·  二进制模型",
            Self::Usd => "USD  ·  二进制模型",
            Self::Usda => "USDA  ·  文本场景",
            Self::Usdz => "USDZ  ·  单文件交付",
            Self::Material => "MaterialX  ·  OpenPBR",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Usdc => "usdc",
            Self::Usd => "usd",
            Self::Usda => "usda",
            Self::Usdz => "usdz",
            Self::Material => "mtlx",
        }
    }

    fn request(self, source: &Path, suffix: &str) -> Request {
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let ext = self.extension();
        Request::file(self.label(), ext, format!("{stem}-{suffix}.{ext}"))
    }
}

impl App {
    /// 冻结当前选区；对话框打开期间的改选不会改变导出对象。
    pub(super) fn queue_selection_save(&mut self, format: Format) -> Result<()> {
        let output = self.reserve_output()?;
        let model = self.active.as_mut().context("等待文档")?;
        let panel = self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .context("等待实体树")?;
        let roots = panel.transform.export_roots(&model._document.world)?;
        let export = model._document.export_selection(&roots)?;
        let request = format.request(&model.path, "选区");
        self.choose_asset(output, request, export, true)
    }

    pub(super) fn save_asset(&mut self, cmd: MaterialEdit) -> Result<()> {
        let output = self.reserve_output()?;
        let (format, only) = match cmd {
            MaterialEdit::SaveModel => (Format::Usdc, None),
            MaterialEdit::ExportText => (Format::Usda, None),
            MaterialEdit::ExportBundle => (Format::Usdz, None),
            MaterialEdit::SaveMaterial(i) => (Format::Material, Some(i)),
            _ => anyhow::bail!("未知保存命令"),
        };
        let suffix = only.map_or_else(|| "导出".to_owned(), |i| format!("材质{}", i + 1));
        let model = self.active.as_mut().context("等待文档")?;
        let window = &self.view.as_ref().context("等待视口")?.window;
        let request = format.request(&model.path, &suffix);
        let export = model.export_snapshot(only, window)?;
        self.choose_asset(output, request, export, false)
    }

    fn save_feedback(&self, selection: bool) -> &crate::files::Slot {
        if selection {
            &self.receipts.tree
        } else {
            &self.receipts.material
        }
    }

    fn choose_asset(
        &self,
        output: Output,
        request: Request,
        export: Export,
        selection: bool,
    ) -> Result<()> {
        output.choose_file(self, request, move |app, choice| {
            let dispatch = choice.and_then(|choice| {
                let Some(target) = choice else { return Ok(()) };
                app.save_feedback(selection).submit(|ticket| {
                    let task = app.status.begin("导出开放标准资产");
                    app.file_work(
                        Lane::Write,
                        move || {
                            export
                                .publish(&target)
                                .with_context(|| format!("写入 {}", target.path().display()))?;
                            Ok(format!("已保存 {}", target.path().display()))
                        },
                        move |app, result| {
                            drop(task);
                            // 只让最新成功更新成功栏。任何已受理任务的失败都要明确告知。
                            if app.save_feedback(selection).accepts(ticket, &result) {
                                app.asset_receipt(selection, result);
                            }
                        },
                    )
                })
            });
            if let Err(e) = dispatch {
                app.asset_receipt(selection, Err(e));
            }
        })
    }

    pub(crate) fn asset_receipt(&mut self, selection: bool, result: Result<String>) {
        let (message, failed) = match result {
            Ok(s) => (s, false),
            Err(e) => (format!("保存失败：{e:#}"), true),
        };
        let Some(view) = &mut self.view else { return };
        view.window.set_instance_title(&message);
        view.window.request_redraw();
        let (key, feedback) = if selection {
            ("tree", &mut self.outliner.model.save_status)
        } else if let Some(panel) = &mut view.panel {
            ("material", &mut panel.material.export_status)
        } else {
            return;
        };
        if failed {
            feedback.failed(message);
        } else {
            feedback.saved(message);
        }
        self.windows.refresh(key);
    }
}
