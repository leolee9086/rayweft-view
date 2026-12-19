//! 材质命令随编辑服务装卸；即使没有检查器，文档的历史和 GPU 同步仍然有效。
use super::{Empty, Main, Replay, SHARED};
use anyhow::{Context as _, Result, ensure};
use cordis::Context;
use cordis_commands::{Commands, Output};
use rayweft_material_api::{Edit, Materials};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Emission {
    document: u64,
    index: usize,
    color: [f32; 3],
    intensity: f32,
}

pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let api = ctx.try_service::<Materials>()?;
    let a = api.clone();
    bus.register(
        ctx,
        "material_list",
        "列出当前材质和参数",
        SHARED,
        move |_: Empty| {
            let a = a.clone();
            async move {
                let layer = a.snapshot().context("等待材质")?;
                let items = layer
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(index, e)| {
                        json!({
                            "index":index,"name":e.name,"settings":e.recipe.settings
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(Output::Json(
                    json!({"document":layer.document,"enabled":layer.enabled,"items":items}),
                ))
            }
        },
    )?;
    let a = api;
    bus.register(
        ctx,
        "material_emission",
        "提交线性 RGB 发光颜色和强度，0 关闭",
        SHARED,
        move |p: Emission| {
            let a = a.clone();
            async move {
                let layer = a.snapshot().context("等待材质")?;
                ensure!(
                    layer.document == p.document && layer.enabled,
                    "文档已变更或覆盖已关闭"
                );
                ensure!(
                    p.color.iter().all(|v| (0.0..=1.).contains(v))
                        && (0.0..=1e6).contains(&p.intensity),
                    "发光参数越界"
                );
                layer.entries.get(p.index).context("材质不存在")?;
                a.submit(p.document, Edit::Emission(p.index, p.color, p.intensity))?;
                Ok(Output::Json(json!({"queued":true})))
            }
        },
    )?;

    // 列表读快照，发光异步入队。回放须等事件线程提交后才可向调用方确认。
    let h = host.clone();
    bus.register(
        ctx,
        "material_history",
        "撤销材质编辑，redo=true 重做。返回时已提交到当前文档。",
        SHARED,
        move |p: Replay| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let m = app.active.as_mut().context("等待模型")?;
                    ensure!(p.document == m.id, "文档已切换");
                    let v = app.view.as_mut().context("等待窗口")?;
                    let b = app.materials.bridge.as_ref().context("材质服务未启用")?;
                    b.execute(
                        m.id,
                        &mut m._document.world,
                        v.trace.as_mut().context("等待材质就绪")?,
                        if p.redo { Edit::Redo } else { Edit::Undo },
                    )?;
                    v.invalidate();
                    v.window.request_redraw();
                    app.windows.refresh("material");
                    Ok(Output::Json(json!({"document":p.document,"redo":p.redo})))
                })
                .await
            }
        },
    )
}
