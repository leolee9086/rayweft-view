use super::*;
use crate::input::{CTRL, Gesture, SHIFT};
use rayweft_view::archive::SelectionOrigin;
pub(crate) const PIN: Scope = Scope::region("placement.pin", "模型放置点");
pub(crate) const PROMPT: Scope = Scope::region("open.dialog", "打开模型对话框");

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Save {
    document: u64,
    /// 新文件的绝对路径，父目录必须存在。
    path: std::path::PathBuf,
    /// 保存单个材质时指定材质面板行号（从 0 开始）；目标后缀用 .usdz 单文件（含贴图）或 .mtlx。
    material_row: Option<usize>,
    /// 由当前文档 entity_tree 返回的模型或组合句柄。不能与 material_row 同用。
    entities: Option<Vec<String>>,
    /// 仅选区可用。省略保留世界坐标，custom.point 为世界米。
    origin: Option<SelectionOrigin>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlacementOrigin {
    document: u64,
    /// 省略时只查询；修改对当前选区的手柄和 GUI 另存默认值生效。
    origin: Option<SelectionOrigin>,
}

pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    let files = ctx.try_service::<crate::files::Files>()?;
    let editor = host.clone();
    bus.register(
        ctx,
        "selection_origin",
        "查询或编辑当前选区的摆放原点（世界米）；不移动模型。将返回的 origin 传入 model_save 可按此导出。",
        move |request: PlacementOrigin| {
            let editor = editor.clone();
            async move {
                editor.ask(move |app| {
                    let result = app.selection_origin(request.document, request.origin)?;
                    Ok(Output::Json(result))
                }).await
            }
        },
    )?;
    bus.register(
        ctx,
        "model_save",
        "另存整场到新 USD/USDA/USDC/USDZ，含环境 HDR、环境主灯、当前相机与书签；指定 entities 则只存模型分支。单材质用 material_row 和 .usdz 单文件或 .mtlx。不弹框，写入成功后才返回。",
        move |p: Save| {
            let h = h.clone();
            let files = files.clone();
            async move {
                let Save { document, path, material_row, entities, origin } = p;
                ensure!(entities.is_some() || origin.is_none(), "只有指定 entities 的选区另存才能设置原点");
                ensure!(entities.is_none() || material_row.is_none(), "选区不能同时指定单材质");
                let selected = entities.is_some();
                let snapshot = h.ask(move |app| {
                    ensure!(!app.loading, "等待场景就绪");
                    let model = app.active.as_mut().context("等待文档")?;
                    ensure!(model.id == document, "文档已切换");
                    if let Some(handles) = entities {
                        let ids = app.transforms.resolve_selection(&model._document.world, handles)?;
                        return model._document.export_selection_at(&ids, origin.unwrap_or_default());
                    }
                    let view = app.view.as_ref().context("等待视口")?;
                    model.export_snapshot(material_row, &view.window)
                });
                files.export_new(path, snapshot, move |snapshot, target| {
                    snapshot.publish(target)?;
                    let mut receipt = json!({
                        "document": document, "path": target.path(), "material_row": material_row
                    });
                    if selected {
                        receipt["selection"] = snapshot.summary();
                    } else if material_row.is_none() {
                        receipt["environment"] = snapshot.summary()["environment"].take();
                    }
                    Ok(Output::Json(receipt))
                }).await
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
    .mount_local_only(
        ctx,
        bus,
        "placement_drag",
        "依赖本机落点捕获；指定坐标可用 model_import 的 reposition",
    )?;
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
    .mount_local_only(
        ctx,
        bus,
        "cancel_open",
        "仅取消当前焦点提示；按票据取消用 model_import 的 choose",
    )?;
    #[cfg(windows)]
    {
        Binding::on(
            "保存模型",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyS).with(CTRL | SHIFT)],
            |a: &mut App, _| a.save_model_dialog(),
        )
        .mount_local_only(
            ctx,
            bus,
            "model_save_dialog",
            "需本人选择位置并确认覆盖；另存新文件用 model_save",
        )?;
        Binding::on(
            "打开模型或全景",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyO).with(CTRL)],
            |app: &mut App, _| app.open_dialog(false),
        )
        .mount_local_only(
            ctx,
            bus,
            "file_open_dialog",
            "依赖本机文件选择器；打开模型用 model_import",
        )?;
    }
    Ok(())
}
