use super::*;
use crate::input::{CTRL, Gesture, SHIFT};
pub(crate) const PIN: Scope = Scope::region("placement.pin", "模型放置点");
pub(crate) const PROMPT: Scope = Scope::region("open.dialog", "打开模型对话框");
impl App {
    pub(crate) fn save_model_dialog(&self) -> Result<()> {
        let id = self.active.as_ref().context("等待模型")?.id;
        self.proxy
            .send_event(Message::Material(id, Edit::SaveModel))
            .map_err(|_| anyhow::anyhow!("窗口已关闭"))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Save {
    document: u64,
    /// 新文件的绝对路径，父目录必须存在。
    path: std::path::PathBuf,
    /// 保存单个 MaterialX 时指定材质面板行号（从 0 开始）。
    material_row: Option<usize>,
    /// 由当前文档 entity_tree 返回的模型或组合句柄。不能与 material_row 同用。
    entities: Option<Vec<String>>,
}

pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    bus.register(
        ctx,
        "model_save",
        "另存整场到新 USD/USDA/USDC/USDZ，含当前相机与书签；指定 entities 则只存模型分支。单材质用 material_row 和 MTLX。不弹框，写入成功后才返回。",
        SHARED,
        move |p: Save| {
            let h = h.clone();
            async move {
                let Save { document, path, material_row, entities } = p;
                ensure!(entities.is_none() || material_row.is_none(), "选区不能同时指定单材质");
                let selected = entities.is_some();
                ensure!(path.is_absolute(), "请使用绝对路径");
                let snapshot = h.ask(move |app| {
                    ensure!(!app.loading, "等待场景就绪");
                    let model = app.active.as_mut().context("等待文档")?;
                    ensure!(model.id == document, "文档已切换");
                    if let Some(handles) = entities {
                        let ids = app.transforms.resolve_selection(&model._document.world, handles)?;
                        return model._document.export_selection(&ids);
                    }
                    let view = app.view.as_ref().context("等待视口")?;
                    model.export_snapshot(material_row, &view.window)
                }).await?;
                tokio::task::spawn_blocking(move || {
                    snapshot.save(&path)?;
                    let mut receipt = json!({"document":document, "path":path, "material_row":material_row});
                    if selected {
                        receipt["selection"] = snapshot.summary();
                    }
                    Ok(Output::Json(receipt))
                }).await?
            }
        },
    )?;
    Binding::state(
        "拖动落点",
        PIN,
        Trigger::Drag,
        [mouse(M::Left)],
        Gesture::Start,
    )
    .mount(ctx, bus, "placement_drag")?;
    Binding::on(
        "取消打开模型",
        PROMPT,
        Trigger::Press,
        [key(K::Escape)],
        |a: &mut App, _| {
            if let Some(p) = a.view.as_mut().and_then(|v| v.panel.as_mut())
                && let Some(q) = &p.prompt
            {
                p.decision = Some((q.ticket, crate::model_queue::Choice::Cancel));
            }
            Ok(())
        },
    )
    .mount(ctx, bus, "cancel_open")?;
    #[cfg(windows)]
    {
        Binding::on(
            "保存模型",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyS).with(CTRL | SHIFT)],
            |a: &mut App, _| a.save_model_dialog(),
        )
        .mount(ctx, bus, "model_save_dialog")?;
        Binding::on(
            "打开模型或全景",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyO).with(CTRL)],
            |app: &mut App, _| {
                if let Some(window) = &app.window
                    && let Some(path) = rfd::FileDialog::new()
                        .set_parent(window.as_ref())
                        .add_filter(
                            "Model or panorama",
                            &app.importer
                                .extensions()
                                .chain(["hdr", "exr"])
                                .collect::<Vec<_>>(),
                        )
                        .pick_file()
                {
                    app.open(path);
                }
                Ok(())
            },
        )
        .mount(ctx, bus, "file_open_dialog")?;
    }
    Ok(())
}
