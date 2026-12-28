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
    Mtlx,
}

impl Format {
    /// 模型和选区无条件默认 USDZ；源文件只用于生成默认文件名，不再决定默认类型。
    pub(crate) const MODELS: [Self; 4] = [Self::Usdz, Self::Usdc, Self::Usda, Self::Usd];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Usdc => "USDC  ·  二进制模型",
            Self::Usd => "USD  ·  二进制模型",
            Self::Usda => "USDA  ·  文本场景",
            Self::Usdz => "USDZ  ·  单文件交付",
            Self::Material => "USDZ  ·  单文件材质",
            Self::Mtlx => "MaterialX  ·  OpenPBR 文本",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Usdc => "usdc",
            Self::Usd => "usd",
            Self::Usda => "usda",
            Self::Usdz | Self::Material => "usdz",
            Self::Mtlx => "mtlx",
        }
    }

    /// 列表、默认扩展名与文件名来自相同的首选项，不继承上一次选择。
    /// USDZ 始终排在默认项，不因源文件后缀而改变；其它格式须明确选择。
    pub(crate) fn model_request(source: &Path, suffix: &str) -> Request {
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        Request::File {
            types: Self::MODELS
                .into_iter()
                .map(|f| (f.label(), f.extension()))
                .collect(),
            name: format!("{stem}-{suffix}.{}", Self::MODELS[0].extension()),
        }
    }

    /// 材质默认存 USDZ 单文件；MaterialX 作为显式备选保留在同一保存窗口。
    pub(crate) fn material_request(source: &Path, suffix: &str) -> Request {
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        Request::File {
            types: vec![
                (Self::Material.label(), Self::Material.extension()),
                (Self::Mtlx.label(), Self::Mtlx.extension()),
            ],
            name: format!("{stem}-{suffix}.{}", Self::Material.extension()),
        }
    }

    pub(crate) fn request(self, source: &Path, suffix: &str) -> Request {
        if self == Self::Material {
            return Self::material_request(source, suffix);
        }
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let ext = self.extension();
        Request::file(self.label(), ext, format!("{stem}-{suffix}.{ext}"))
    }
}

impl App {
    pub(super) fn queue_selection_save(&mut self) -> Result<()> {
        self.open_selection_save(crate::selection_save::Target::Current)
    }

    /// 先冻结选区和原点，再选择路径；等待系统对话框时不再读取活动文档。
    pub(super) fn save_selection_at(
        &mut self,
        document: u64,
        roots: &[bevy_ecs::entity::Entity],
        origin: rayweft_view::archive::SelectionOrigin,
    ) -> Result<()> {
        let output = self.reserve_output()?;
        let model = self.active.as_mut().context("等待文档")?;
        anyhow::ensure!(!self.loading && model.id == document, "文档已切换");
        let export = model._document.export_selection_at(roots, origin)?;
        let request = Format::model_request(&model.path, "选区");
        self.choose_asset(output, request, export, true)
    }

    /// 工具栏与快捷键未指定格式，无条件默认 USDZ；菜单中明确写着 USDC/USDA/USDZ 的命令仍用所选格式。
    pub(crate) fn save_model_dialog(&mut self) -> Result<()> {
        self.save_document(None, None)
    }

    pub(super) fn save_asset(&mut self, cmd: MaterialEdit) -> Result<()> {
        let (format, only) = match cmd {
            MaterialEdit::SaveModel => (Format::Usdc, None),
            MaterialEdit::ExportText => (Format::Usda, None),
            MaterialEdit::ExportBundle => (Format::Usdz, None),
            MaterialEdit::SaveMaterial(i) => (Format::Material, Some(i)),
            _ => anyhow::bail!("未知保存命令"),
        };
        self.save_document(Some(format), only)
    }

    fn save_document(&mut self, format: Option<Format>, only: Option<usize>) -> Result<()> {
        let output = self.reserve_output()?;
        let suffix = only.map_or_else(|| "导出".to_owned(), |i| format!("材质{}", i + 1));
        let model = self.active.as_mut().context("等待文档")?;
        let window = &self.view.as_ref().context("等待视口")?.window;
        let request = match format {
            Some(format) => format.request(&model.path, &suffix),
            None => Format::model_request(&model.path, &suffix),
        };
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
        let (export, review) = export.review_materials();
        output.choose_reviewed_file(self, request, review, move |app, choice| {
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
