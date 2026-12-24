//! 主线程只处理选择与路径，发布器在后台持有不可变资产。
use super::{App, EventLoopProxy, Message, Window};
use anyhow::{Context as _, Result, ensure};
use rayweft_view::archive::Export;
use std::path::{Path, PathBuf};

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

    pub(super) fn destination(
        self,
        window: &Window,
        source: &Path,
        suffix: &str,
    ) -> Option<PathBuf> {
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let ext = self.extension();
        let mut path = rfd::FileDialog::new()
            .set_parent(window)
            .add_filter(self.label(), &[ext])
            .set_file_name(format!("{stem}-{suffix}.{ext}"))
            .save_file()?;
        if path.extension().is_none() {
            path.set_extension(ext);
        }
        Some(path)
    }
}

impl App {
    /// 在菜单点击的这一帧冻结资产。等 egui 绘制结束才显示系统对话框，
    /// 中途切换文档则取消请求，绝不对新文档重新解释旧选择。
    pub(super) fn queue_selection_save(&mut self, format: Format) -> Result<()> {
        ensure!(!self.loading, "等待场景就绪");
        let model = self.active.as_mut().context("等待文档")?;
        let panel = self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .context("等待实体树")?;
        let roots = panel.transform.export_roots(&model._document.world)?;
        let export = model._document.export_selection(&roots)?;
        let id = model.id;
        self.proxy
            .send_event(Message::Execute(Box::new(move |app| {
                let Some(model) = app.active.as_ref().filter(|m| m.id == id) else {
                    return;
                };
                let Some(view) = &app.view else { return };
                if let Some(path) = format.destination(&view.window, &model.path, "选区") {
                    publish(&view.window, app.proxy.clone(), id, export, path);
                }
            })))
            .map_err(|_| anyhow::anyhow!("窗口已关闭"))
    }
}

pub(super) fn publish(
    window: &Window,
    proxy: EventLoopProxy<Message>,
    id: u64,
    export: Export,
    path: PathBuf,
) {
    window.set_title("正在导出开放标准资产…");
    rayon::spawn(move || {
        let _ = proxy.send_event(match export.save(&path) {
            Ok(()) => Message::Saved(id, format!("已保存 {}", path.display())),
            Err(e) => Message::DropError(id, format!("保存失败：{e:#}")),
        });
    });
}
