//! 面板和自动化共用一个文档时钟。连续播放与定位调用同一采样和渲染同步。
use super::*;
use crate::transform_panel::ModifierEdit;
use rayweft_view::transforms::modifiers::{Modifiers, Stack, TransformModifier, Transport};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Query {
    document: u64,
    entity: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditRequest {
    document: u64,
    entity: String,
    edit: ModifierEdit,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlaybackRequest {
    document: u64,
    control: Transport,
}

pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    bus.register(
        ctx,
        "modifier_list",
        "查询插件类型、参数顺序和播放状态。传入实体编号同时返回创作变换和挂载栈",
        SHARED,
        move |p: Query| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let model = app.active.as_ref().context("等待文档")?;
                    ensure!(p.document == model.id, "文档已切换");
                    let w = &model._document.world;
                    let id = p
                        .entity
                        .as_deref()
                        .map(|s| app.transforms.resolve(w, s))
                        .transpose()?;
                    let manual = id.and_then(|e| w.get::<TransformModifier>(e)).map(|m| {
                        json!({
                            "input":m.input().to_cols_array(), "output":m.output().to_cols_array()
                        })
                    });
                    let layers = id
                        .and_then(|e| w.get::<Stack>(e))
                        .map_or(&[][..], Stack::layers);
                    Ok(Output::Json(json!({
                        "document":p.document, "entity":p.entity, "types":app.modifiers.specs(),
                        "transform":manual, "layers":layers, "playback":Modifiers::state(w)
                    })))
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "modifier_edit",
        "set 按插件声明的参数顺序挂载或更新，remove 移除，reset 重置手动变换。每项编辑可撤销",
        SHARED,
        move |p: EditRequest| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let api = app.transforms.clone();
                    execute_transform(app, p.document, &api, Action::Modifier(p.entity, p.edit))
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "modifier_playback",
        "控制文档动画。play 播放或继续，pause 暂停，seek 按秒定位并暂停，stop 停止并恢复创作姿态",
        SHARED,
        move |p: PlaybackRequest| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let api = app.transforms.clone();
                    execute_transform(app, p.document, &api, Action::Playback(p.control))
                })
                .await
            }
        },
    )
}

pub(super) fn run(app: &mut App, op: Transport) -> Result<(usize, bool)> {
    let model = app.active.as_mut().context("等待文档")?;
    let view = app.view.as_mut().context("等待视口")?;
    ensure!(view.shot.is_none(), "请等待出图结束");
    let native = model.native.is_some();
    let w = &mut model._document.world;
    if !Modifiers::active(w) {
        app.transforms.navigation(w, model.camera)?;
    }
    let (updated, rebuilt) = app.modifiers.transport(w, op, |source, ids| {
        if ids.is_empty() {
            return Ok((0, false));
        }
        view.sync_nodes(source, ids, native)
    })?;
    let camera_changed = app.transforms.pull_camera(w, &mut model.camera)?;
    if updated > 0 || camera_changed {
        view.invalidate();
    } else if Modifiers::state(w).playing {
        view.window.request_redraw();
    }
    if let Some(panel) = view.panel.as_mut()
        && panel.transform.open
    {
        app.windows.refresh("properties");
    }
    Ok((updated + usize::from(camera_changed), rebuilt))
}

/// 离开动画预览再开始写编辑基。用户已发起镜头导航时，保留本次导航的目标。
pub(crate) fn stop(app: &mut App) -> Result<()> {
    let Some(m) = app.active.as_ref() else {
        return Ok(());
    };
    if !Modifiers::active(&m._document.world) {
        return Ok(());
    }
    let orbit = app
        .transforms
        .navigation_changed(&m._document.world, m.camera)
        .then_some(m.camera);
    run(app, Transport::Stop)?;
    if let Some(camera) = orbit {
        app.active.as_mut().unwrap().camera = camera;
    }
    Ok(())
}

pub(super) fn tick(app: &mut App) {
    if app.loading || app.view.as_ref().is_none_or(|v| v.shot.is_some()) {
        return;
    }
    let Some(model) = app.active.as_ref() else {
        return;
    };
    let w = &model._document.world;
    if !Modifiers::active(w) {
        return;
    }
    let result = if app.transforms.navigation_changed(w, model.camera) {
        stop(app)
    } else if let Some(op) = app.modifiers.due(w) {
        run(app, op).map(drop)
    } else {
        return;
    };
    if let Err(err) = result {
        eprintln!("动画已暂停 {err:#}");
        if let Some(p) = app.view.as_mut().and_then(|v| v.panel.as_mut()) {
            p.transform.error = Some(err.to_string());
            app.windows.refresh("properties");
        }
    }
}
