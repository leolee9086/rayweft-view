//! 同窗协作安全命令。只挂在普通窗口的独立总线上，仅接受附着的 Automation 会话；
//! 写入走 execute_collaboration（与界面同一套校验、渲染同步和撤销栈），不抢选区。
use super::{Main, execute_collaboration};
use crate::App;
use crate::collaboration::{self, ConnectionId, Expect, Pending, PendingInfo, Receipt};
use crate::transform_panel::Action;
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::entity::Entity;
use cordis::Context;
use cordis_commands::{Commands, Only, Output, Source};
use rayweft_view::transforms::lights;
use rayweft_view::transforms::operation::Target;
use rayweft_view::transforms::organize::{self, DropAt};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::oneshot;

/// 注册协作安全子集。总线由组合根单独创建，不向它注册旧的不安全写接口、
/// 路径工具或隐式抢选命令。
pub(super) fn register(
    ctx: &Context,
    bus: &Arc<Commands>,
    host: &(Main, collaboration::Session),
) -> Result<()> {
    let (main, session) = host;
    let only = Only {
        source: Source::Automation,
        reason: "协作命令只接受附着的本机 MCP 会话调用",
    };

    let h = main.clone();
    bus.register_only(
        ctx,
        "collab_status",
        "只读：当前文档版本 versions、可直接回填的预检版本 expect、忙碌与预览状态、待确认删除和选区摘要。",
        only,
        move |_: StatusArgs| {
            let h = h.clone();
            async move {
                let value = h.ask(move |app| Ok(status_value(app))).await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    bus.register_only(
        ctx,
        "collab_list",
        "只读：没有句柄时列出根节点；传 parent 句柄时列出它的直接子项。每项含 entity 句柄、name、kind、children 数与是否选中，按树序分页。",
        only,
        move |p: ListArgs| {
            let h = h.clone();
            async move {
                let value = h.ask(move |app| list_value(app, &p)).await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    bus.register_only(
        ctx,
        "collab_nodes",
        "只读：按显式句柄查节点详情（name、kind、parent、local_matrix、position、world_position、是否选中、灯光当前值与原始值）。全部句柄必须有效。",
        only,
        move |p: NodesArgs| {
            let h = h.clone();
            async move {
                let value = h.ask(move |app| nodes_value(app, &p)).await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    bus.register_only(
        ctx,
        "collab_selection",
        "只读：人的当前选区快照（primary、handles、revision）。仅当确实要基于人的选区时才使用；写入仍按句柄与预检版本执行。",
        only,
        move |_: SelectionArgs| {
            let h = h.clone();
            async move {
                let value = h.ask(selection_value).await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    let s = session.clone();
    bus.register_only(
        ctx,
        "collab_rename",
        "按句柄重命名节点；必须带 expect 预检版本。不改选区、不抢焦点。request 为可选请求号：同号同参重试返回原回执。",
        only,
        move |p: RenameArgs| {
            let h = h.clone();
            let s = s.clone();
            async move {
                let fixed = request_arg(p.request.clone())?;
                let fingerprint = format!("rename|{}|{}|{}", p.entity, p.name, expect_key(&p.expect));
                let conn = s.current_session();
                let value = h
                    .ask(move |app| {
                        let request = match fixed {
                            Some(id) => id,
                            None => app.collaboration.auto_request(),
                        };
                        let snap = collaboration::snapshot(app);
                        let before = match collaboration::gate(
                            &app.collaboration,
                            &snap,
                            conn,
                            &request,
                            &fingerprint,
                            &p.expect,
                        ) {
                            Ok(versions) => versions,
                            Err(value) => return Ok(value),
                        };
                        let session = app.collaboration.clone();
                        let targets = vec![p.entity.clone()];
                        let summary = format!("AI 重命名“{}”", p.name.trim());
                        let value = commit(
                            app,
                            &session,
                            &request,
                            &fingerprint,
                            before,
                            targets,
                            summary,
                            Action::Rename(p.entity, p.name),
                        );
                        Ok(value)
                    })
                    .await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    let s = session.clone();
    bus.register_only(
        ctx,
        "collab_light",
        "按句柄调灯：edit 与属性窗共用 lights::Edit（action=set 带 patch 字段，action=exposure 带 stops，action=reset）。必须带 expect；不改选区。",
        only,
        move |p: LightArgs| {
            let h = h.clone();
            let s = s.clone();
            async move {
                let fixed = request_arg(p.request.clone())?;
                let fingerprint = format!("light|{}|{:?}|{}", p.entity, p.edit, expect_key(&p.expect));
                let conn = s.current_session();
                let value = h
                    .ask(move |app| {
                        let request = match fixed {
                            Some(id) => id,
                            None => app.collaboration.auto_request(),
                        };
                        let snap = collaboration::snapshot(app);
                        let before = match collaboration::gate(
                            &app.collaboration,
                            &snap,
                            conn,
                            &request,
                            &fingerprint,
                            &p.expect,
                        ) {
                            Ok(versions) => versions,
                            Err(value) => return Ok(value),
                        };
                        let session = app.collaboration.clone();
                        let name = {
                            let model = app.active.as_ref().context("等待文档")?;
                            let w = &model._document.world;
                            let id = app.transforms.resolve(w, &p.entity)?;
                            ensure!(lights::Snapshot::read(w, id).is_some(), "该实体不是灯光");
                            app.transforms
                                .transform_row(w, id)
                                .and_then(|row| row.name)
                                .unwrap_or_else(|| p.entity.clone())
                        };
                        let targets = vec![p.entity.clone()];
                        let op = p.edit.on(Target::Handle(p.entity));
                        let summary = format!("AI 调整灯光“{name}”");
                        let value = commit(
                            app,
                            &session,
                            &request,
                            &fingerprint,
                            before,
                            targets,
                            summary,
                            Action::Operation(op),
                        );
                        Ok(value)
                    })
                    .await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    let s = session.clone();
    bus.register_only(
        ctx,
        "collab_group",
        "批量建组：entities 为明确句柄（至少两个，父子去重后按树序）。沿用 organize::group 事务：最近公共祖先下首个相关分支处，保持世界矩阵，一步撤销；不抢选区。",
        only,
        move |p: GroupArgs| {
            let h = h.clone();
            let s = s.clone();
            async move {
                let fixed = request_arg(p.request.clone())?;
                let fingerprint = format!(
                    "group|{}|{}|{}|{:?}",
                    p.entities.join(","),
                    p.name,
                    expect_key(&p.expect), p.accept_display
                );
                let conn = s.current_session();
                let value = h
                    .ask(move |app| {
                        let request = match fixed {
                            Some(id) => id,
                            None => app.collaboration.auto_request(),
                        };
                        let snap = collaboration::snapshot(app);
                        let before = match collaboration::gate(
                            &app.collaboration,
                            &snap,
                            conn,
                            &request,
                            &fingerprint,
                            &p.expect,
                        ) {
                            Ok(versions) => versions,
                            Err(value) => return Ok(value),
                        };
                        let session = app.collaboration.clone();
                        let api = app.transforms.clone();
                        let ids = {
                            let model = app.active.as_ref().context("等待文档")?;
                            let w = &model._document.world;
                            p.entities
                                .iter()
                                .map(|handle| api.resolve(w, handle))
                                .collect::<Result<Vec<_>>>()?
                        };
                        let op = {
                            let model = app.active.as_ref().context("等待文档")?;
                            let w = &model._document.world;
                            organize::group(w, &ids, &p.name)
                        };
                        op.validate(&api, &app.active.as_ref().context("等待文档")?._document.world)?;
                        if let Some(preview) = check_display(app, &ids, None, p.accept_display, &request, before)? {
                            return Ok(preview);
                        }
                        let targets: Vec<String> =
                            ids.iter().map(|id| id.to_bits().to_string()).collect();
                        let summary = format!("AI 建组“{}”（{} 项）", p.name.trim(), ids.len());
                        let value = commit(
                            app,
                            &session,
                            &request,
                            &fingerprint,
                            before,
                            targets,
                            summary,
                            Action::Operation(op),
                        );
                        Ok(value)
                    })
                    .await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    let s = session.clone();
    bus.register_only(
        ctx,
        "collab_move",
        "批量移动：entities 为明确句柄；target 指定落点（{\"at\":\"before\"|\"inside\"|\"after\",\"entity\":句柄} 或 {\"at\":\"root\"} 移到根层末尾）。保持世界矩阵与相对顺序，一步撤销；不抢选区。",
        only,
        move |p: MoveArgs| {
            let h = h.clone();
            let s = s.clone();
            async move {
                let fixed = request_arg(p.request.clone())?;
                let fingerprint = format!(
                    "move|{}|{:?}|{}|{:?}",
                    p.entities.join(","),
                    p.target,
                    expect_key(&p.expect), p.accept_display
                );
                let conn = s.current_session();
                let value = h
                    .ask(move |app| {
                        let request = match fixed {
                            Some(id) => id,
                            None => app.collaboration.auto_request(),
                        };
                        let snap = collaboration::snapshot(app);
                        let before = match collaboration::gate(
                            &app.collaboration,
                            &snap,
                            conn,
                            &request,
                            &fingerprint,
                            &p.expect,
                        ) {
                            Ok(versions) => versions,
                            Err(value) => return Ok(value),
                        };
                        let session = app.collaboration.clone();
                        let api = app.transforms.clone();
                        let ids = {
                            let model = app.active.as_ref().context("等待文档")?;
                            let w = &model._document.world;
                            p.entities
                                .iter()
                                .map(|handle| api.resolve(w, handle))
                                .collect::<Result<Vec<_>>>()?
                        };
                        let at = {
                            let model = app.active.as_ref().context("等待文档")?;
                            let w = &model._document.world;
                            match &p.target {
                                MoveTarget::Before { entity } => DropAt::Before(api.resolve(w, entity)?),
                                MoveTarget::Inside { entity } => DropAt::Inside(api.resolve(w, entity)?),
                                MoveTarget::After { entity } => DropAt::After(api.resolve(w, entity)?),
                                MoveTarget::Root => DropAt::Root,
                            }
                        };
                        let op = {
                            let model = app.active.as_ref().context("等待文档")?;
                            let w = &model._document.world;
                            organize::relocate(w, &ids, at)
                        };
                        op.validate(&api, &app.active.as_ref().context("等待文档")?._document.world)?;
                        if let Some(preview) = check_display(app, &ids, Some(at), p.accept_display, &request, before)? {
                            return Ok(preview);
                        }
                        let targets: Vec<String> =
                            ids.iter().map(|id| id.to_bits().to_string()).collect();
                        let summary =
                            format!("AI 移动 {} 项到{}", ids.len(), target_text(&p.target));
                        let value = commit(
                            app,
                            &session,
                            &request,
                            &fingerprint,
                            before,
                            targets,
                            summary,
                            Action::Operation(op),
                        );
                        Ok(value)
                    })
                    .await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    let s = session.clone();
    bus.register_only(
        ctx,
        "collab_delete",
        "请求删除：entities 为明确句柄，按真实树序归并父子分支；必须带 expect。窗口会弹出一次确认，等待确认不占文档线程；拒绝、断连、换模、改选或超时都会作废并返回对应回执。",
        only,
        move |p: DeleteArgs| {
            let h = h.clone();
            let s = s.clone();
            async move {
                let fixed = request_arg(p.request.clone())?;
                let fingerprint = format!("delete|{}|{}", p.entities.join(","), expect_key(&p.expect));
                let conn = s.current_session();
                let (tx, rx) = oneshot::channel::<Receipt>();
                let start = h
                    .ask(move |app| begin_delete(app, p, fixed, fingerprint, conn, tx))
                    .await?;
                match start {
                    DeleteStart::Done(value) => Ok(Output::Json(value)),
                    DeleteStart::Waiting(request) => {
                        match tokio::time::timeout(collaboration::CONFIRM_TIMEOUT, rx).await {
                            Ok(Ok(receipt)) => Ok(Output::Json(receipt.json())),
                            Ok(Err(_)) => {
                                Ok(Output::Json(Receipt::cancelled(&request, "窗口已关闭").json()))
                            }
                            Err(_) => {
                                let h = h.clone();
                                let req = request.clone();
                                let _ = h
                                    .ask(move |app| {
                                        app.collaboration
                                            .cancel(&req, "等待窗口确认超时，请重新发起");
                                        Ok(())
                                    })
                                    .await;
                                Ok(Output::Json(
                                    Receipt::expired(&request, "等待窗口确认超时，请重新发起").json(),
                                ))
                            }
                        }
                    }
                }
            }
        },
    )?;

    let h = main.clone();
    bus.register_only(
        ctx,
        "collab_cancel",
        "取消仍在等待窗口确认的删除请求；已结束的请求返回原回执，不会撤回已提交的修改。",
        only,
        move |p: CancelArgs| {
            let h = h.clone();
            async move {
                let request = request_arg(Some(p.request))?.context("需要请求号")?;
                let value = h
                    .ask(move |app| {
                        let session = app.collaboration.clone();
                        let value = if let Some(receipt) =
                            session.cancel(&request, "调用方取消了等待确认的删除请求")
                        {
                            receipt.json()
                        } else if let Some((_, receipt)) = session.lookup(&request) {
                            receipt.json()
                        } else if session.pending().is_some() {
                            Receipt::busy(&request, "当前等待确认的是另一个删除请求").json()
                        } else {
                            Receipt::rejected(&request, "未知请求号").json()
                        };
                        Ok(value)
                    })
                    .await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    let h = main.clone();
    bus.register_only(
        ctx,
        "collab_result",
        "按请求号查询状态：已结束返回原回执（committed/conflict/busy/rejected/cancelled/expired/failed），等待确认返回 pending，未知返回 unknown。",
        only,
        move |p: ResultArgs| {
            let h = h.clone();
            async move {
                let request = request_arg(Some(p.request))?.context("需要请求号")?;
                let value = h
                    .ask(move |app| {
                        let session = app.collaboration.clone();
                        let value = if let Some((_, receipt)) = session.lookup(&request) {
                            receipt.json()
                        } else if let Some(info) =
                            session.pending().filter(|info| info.request == request)
                        {
                            json!({
                                "request": request,
                                "source": "automation",
                                "status": "pending",
                                "session": info.session,
                                "branches": info.branches,
                                "nodes": info.nodes,
                                "hidden": info.hidden,
                            })
                        } else {
                            json!({"request": request, "source": "automation", "status": "unknown"})
                        };
                        Ok(value)
                    })
                    .await?;
                Ok(Output::Json(value))
            }
        },
    )?;

    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatusArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    /// 父节点句柄；省略时列出根节点。
    parent: Option<String>,
    /// 跳过前若干项，用于分页。
    offset: Option<usize>,
    /// 每页数量，默认 64，最多 256。
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NodesArgs {
    /// 明确的实体句柄（十进制实体位，与 collab_list 返回的 entity 相同）。
    handles: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SelectionArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RenameArgs {
    /// 可选请求号；超时重试时传同一个号。
    request: Option<String>,
    expect: Expect,
    entity: String,
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LightArgs {
    /// 可选请求号；超时重试时传同一个号。
    request: Option<String>,
    expect: Expect,
    entity: String,
    edit: lights::Edit,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GroupArgs {
    /// 仅在继承显示预检发生冲突时，检查 affected_states 后带回返回的 accept_display 版本。
    accept_display: Option<u64>,
    /// 可选请求号；超时重试时传同一个号。
    request: Option<String>,
    expect: Expect,
    entities: Vec<String>,
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveArgs {
    /// 仅在继承显示预检发生冲突时，检查 affected_states 后带回返回的 accept_display 版本。
    accept_display: Option<u64>,
    /// 可选请求号；超时重试时传同一个号。
    request: Option<String>,
    expect: Expect,
    entities: Vec<String>,
    target: MoveTarget,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(tag = "at", rename_all = "snake_case", deny_unknown_fields)]
enum MoveTarget {
    /// 插到指定节点之前（与它同父）。
    Before { entity: String },
    /// 作为指定节点的最后一个子项。
    Inside { entity: String },
    /// 插到指定节点之后（与它同父）。
    After { entity: String },
    /// 追加到根层末尾。
    Root,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteArgs {
    /// 可选请求号；超时重试时传同一个号。
    request: Option<String>,
    expect: Expect,
    entities: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CancelArgs {
    request: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ResultArgs {
    request: String,
}

enum DeleteStart {
    Done(Value),
    Waiting(String),
}

fn request_arg(raw: Option<String>) -> Result<Option<String>> {
    match raw {
        None => Ok(None),
        Some(value) => {
            let value = value.trim();
            ensure!(
                !value.is_empty()
                    && value.len() <= 64
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)),
                "请求号只能包含字母、数字和 . _ : -，长度 1–64"
            );
            Ok(Some(value.to_owned()))
        }
    }
}

fn expect_key(expect: &Expect) -> String {
    // 同号重试须包含完整预检条件，尤其是窗口代次及调用者显式依赖的选区。
    format!(
        "{}/{}/{}/{}/{}/{:?}",
        expect.instance,
        expect.document,
        expect.generation,
        expect.tree,
        expect.commit,
        expect.selection
    )
}

fn target_text(target: &MoveTarget) -> String {
    match target {
        MoveTarget::Before { .. } => "指定节点之前".into(),
        MoveTarget::Inside { .. } => "指定节点之内".into(),
        MoveTarget::After { .. } => "指定节点之后".into(),
        MoveTarget::Root => "根层".into(),
    }
}

/// 重挂/建组可以改变其他机位的继承显示。先返回影响清单；明确带回同一显示版本后才提交。
fn check_display(
    app: &mut App,
    ids: &[Entity],
    at: Option<DropAt>,
    accepted: Option<u64>,
    request: &str,
    before: collaboration::Versions,
) -> Result<Option<Value>> {
    use rayweft_view::{
        display_impact,
        hierarchy::{Forest, Trees},
        scene::Node,
    };
    let model = app.active.as_mut().context("等待文档")?;
    let w = &mut model._document.world;
    let roots = app.transforms.branch_roots(w, ids)?;
    let parent = match at {
        None => organize::group_parent(w, &roots)?,
        Some(DropAt::Inside(id)) => Some(id),
        Some(DropAt::Before(id) | DropAt::After(id)) => {
            w.get::<Node>(id).context("目标节点已移除")?.parent
        }
        Some(DropAt::Root) => None,
    };
    // 层次模式不允许跨层多选。不能以移动一半成员的方式偷偷清掉另一半。
    if Trees.mode(w) == rayweft_view::hierarchy::SelectionMode::Hierarchical {
        let moved: std::collections::HashSet<_> = roots.iter().copied().collect();
        let mut levels = Trees.members(w).map(|id| {
            let old = w.get::<Node>(id).and_then(|node| node.parent);
            moved.contains(&id) && (at.is_none() || old != parent)
        });
        if let Some(first) = levels.next()
            && levels.any(|level| level != first)
        {
            return Ok(Some(
                Receipt::busy(request, "会拆开人的层次多选，请先调整选区或切换为直接选择").json(),
            ));
        }
    }
    if let Some(version) = accepted {
        if before.display == version {
            return Ok(None);
        }
        return Ok(Some(
            Receipt::conflict(request, "显示状态已变化，请重新预览", Some(before), None).json(),
        ));
    }
    Trees.get(w);
    let impacts = display_impact::changes(w, w.resource::<Forest>(), &roots, parent);
    if impacts.is_empty() {
        return Ok(None);
    }
    let mut reply = Receipt::conflict(
        request,
        "重挂会改变继承显示，请检查影响后携带 accept_display 版本确认",
        Some(before),
        None,
    )
    .json();
    reply["accept_display"] = json!(before.display);
    reply["affected_states"] = json!(
        impacts
            .iter()
            .map(|c| json!({"id":c.id,"name":c.name,"shown":c.shown,"hidden":c.hidden}))
            .collect::<Vec<_>>()
    );
    Ok(Some(reply))
}

/// 提交一次协作写入：唯一投递入口是 execute_collaboration；回执留存供同号重试。
#[allow(clippy::too_many_arguments)]
fn commit(
    app: &mut App,
    session: &collaboration::Session,
    request: &str,
    fingerprint: &str,
    before: collaboration::Versions,
    targets: Vec<String>,
    summary: String,
    action: Action,
) -> Value {
    let document = before.document;
    let api = app.transforms.clone();
    let result = execute_collaboration(app, document, &api, action);
    let after = collaboration::snapshot(app).versions;
    let receipt = match result {
        Ok(Output::Json(value)) => {
            session.set_last_edit(summary);
            Receipt::committed(request, before, after, targets, value)
        }
        Ok(Output::Png(_)) => {
            Receipt::failed(request, "意外的非 JSON 输出", before, after, targets)
        }
        Err(err) => Receipt::failed(request, format!("{err:#}"), before, after, targets),
    };
    let value = receipt.json();
    session.remember(fingerprint, receipt);
    value
}

fn status_value(app: &App) -> Value {
    let snap = collaboration::snapshot(app);
    let session = &app.collaboration;
    let selection = match app.active.as_ref() {
        Some(model) => {
            let w = &model._document.world;
            let trees = &app.trees;
            json!({
                "revision": trees.selection_revision(w),
                "primary": trees.selected(w).map(|id| id.to_bits().to_string()),
                "count": trees.members(w).count(),
                "editing_filter": trees.editing_filter(w),
            })
        }
        None => Value::Null,
    };
    let pending = session.pending().map(|p| {
        json!({
            "request": p.request,
            "session": p.session,
            "branches": p.branches,
            "nodes": p.nodes,
            "hidden": p.hidden,
        })
    });
    json!({
        "source": "automation",
        "document": snap.document,
        "title": app.active.as_ref().map(|m| m.title.clone()),
        "loading": snap.loading,
        "versions": snap.versions,
        "expect": snap.versions.map(|v| v.expect()),
        "busy": snap.busy(),
        "preview": snap.preview(),
        "pending": pending,
        "selection": selection,
        "last_edit": session.last_edit(),
    })
}

fn list_value(app: &mut App, args: &ListArgs) -> Result<Value> {
    ensure!(!app.loading, "等待场景就绪");
    let api = app.transforms.clone();
    let trees = app.trees.clone();
    let offset = args.offset.unwrap_or(0);
    let limit = args.limit.unwrap_or(64).clamp(1, 256);
    let mut items = Vec::new();
    let document;
    let total;
    {
        let model = app.active.as_mut().context("等待文档")?;
        document = model.id;
        let w = &mut model._document.world;
        let parent = match &args.parent {
            Some(handle) => Some(api.resolve(w, handle)?),
            None => None,
        };
        let (count, page): (usize, Vec<(Entity, String, usize)>) = {
            let forest = trees.get(w);
            let children: &[Entity] = match parent {
                Some(p) => forest
                    .nodes
                    .get(&p)
                    .context("节点已移除")?
                    .children
                    .as_slice(),
                None => forest.roots.as_slice(),
            };
            let page = children
                .iter()
                .skip(offset)
                .take(limit)
                .filter_map(|&id| {
                    forest
                        .nodes
                        .get(&id)
                        .map(|node| (id, node.name.to_string(), node.children.len()))
                })
                .collect();
            (children.len(), page)
        };
        total = count;
        let selected: Vec<Entity> = trees.members(w).collect();
        for (id, name, children) in page {
            let kind = api.transform_row(w, id).map_or("group", |row| row.kind);
            items.push(json!({
                "entity": id.to_bits().to_string(),
                "name": name,
                "kind": kind,
                "children": children,
                "selected": selected.contains(&id),
            }));
        }
    }
    let snap = collaboration::snapshot(app);
    Ok(json!({
        "source": "automation",
        "document": document,
        "total": total,
        "offset": offset,
        "nodes": items,
        "versions": snap.versions,
        "expect": snap.versions.map(|v| v.expect()),
    }))
}

fn nodes_value(app: &mut App, args: &NodesArgs) -> Result<Value> {
    ensure!(!app.loading, "等待场景就绪");
    let api = app.transforms.clone();
    let trees = app.trees.clone();
    let mut items = Vec::with_capacity(args.handles.len());
    let document;
    {
        let model = app.active.as_mut().context("等待文档")?;
        document = model.id;
        let w = &mut model._document.world;
        let selected: Vec<Entity> = trees.members(w).collect();
        for handle in &args.handles {
            let id = api
                .resolve(w, handle)
                .with_context(|| format!("无效实体句柄 {handle}"))?;
            let row = api.transform_row(w, id).context("节点已移除")?;
            let light = lights::Snapshot::read(w, id);
            items.push(json!({
                "entity": id.to_bits().to_string(),
                "name": row.name,
                "kind": row.kind,
                "parent": row.parent,
                "local_matrix": row.local_matrix,
                "position": row.position,
                "world_position": row.world_position,
                "selected": selected.contains(&id),
                "light": light,
            }));
        }
    }
    let snap = collaboration::snapshot(app);
    Ok(json!({
        "source": "automation",
        "document": document,
        "nodes": items,
        "versions": snap.versions,
        "expect": snap.versions.map(|v| v.expect()),
    }))
}

fn selection_value(app: &mut App) -> Result<Value> {
    ensure!(!app.loading, "等待场景就绪");
    let trees = app.trees.clone();
    let document;
    let revision;
    let primary;
    let handles;
    let filter;
    {
        let model = app.active.as_ref().context("等待文档")?;
        document = model.id;
        let w = &model._document.world;
        revision = trees.selection_revision(w);
        primary = trees.selected(w).map(|id| id.to_bits().to_string());
        handles = trees
            .members(w)
            .map(|id| id.to_bits().to_string())
            .collect::<Vec<_>>();
        filter = trees.editing_filter(w);
    }
    let snap = collaboration::snapshot(app);
    Ok(json!({
        "source": "automation",
        "document": document,
        "selection": {
            "revision": revision,
            "primary": primary,
            "handles": handles,
            "editing_filter": filter,
        },
        "versions": snap.versions,
        "expect": snap.versions.map(|v| v.expect()),
    }))
}

fn begin_delete(
    app: &mut App,
    args: DeleteArgs,
    fixed: Option<String>,
    fingerprint: String,
    connection: ConnectionId,
    reply: oneshot::Sender<Receipt>,
) -> Result<DeleteStart> {
    let request = match fixed {
        Some(id) => id,
        None => app.collaboration.auto_request(),
    };
    let snap = collaboration::snapshot(app);
    let before = match collaboration::gate(
        &app.collaboration,
        &snap,
        connection,
        &request,
        &fingerprint,
        &args.expect,
    ) {
        Ok(versions) => versions,
        Err(value) => return Ok(DeleteStart::Done(value)),
    };
    let session = app.collaboration.clone();
    let api = app.transforms.clone();
    let trees = app.trees.clone();
    let document = before.document;
    let ids: Vec<Entity> = {
        let model = app.active.as_ref().context("等待文档")?;
        let w = &model._document.world;
        ensure!(!trees.editing_filter(w), "正在编辑裁剪候选，不能批量删除");
        args.entities
            .iter()
            .map(|handle| api.resolve(w, handle))
            .collect::<Result<Vec<_>>>()?
    };
    ensure!(!ids.is_empty(), "需要明确的实体句柄");
    let model = app.active.as_mut().context("等待文档")?;
    let w = &mut model._document.world;
    let world = w.id();
    let plan = api.prepare_deletion(w, &ids)?;
    let branches = plan.roots().len();
    let nodes = plan.affected().len();
    let hidden = app.outliner.model.hidden_count(w, plan.affected());
    let names: Vec<String> = {
        let forest = trees.get(w);
        plan.roots()
            .iter()
            .filter_map(|&id| forest.nodes.get(&id).map(|b| b.name.to_string()))
            .collect()
    };
    let mut description = format!("删除 {branches} 个分支，共 {nodes} 个节点");
    if !names.is_empty() {
        description.push('：');
        description.push_str(&names.iter().take(3).cloned().collect::<Vec<_>>().join("、"));
        if names.len() > 3 {
            description.push_str(&format!(" 等 {} 个分支", names.len()));
        }
    }
    description.push('。');
    if hidden > 0 {
        description.push_str(&format!("其中 {hidden} 个节点因折叠或搜索未显示。"));
    }
    let info = PendingInfo {
        request: request.clone(),
        description,
        session: connection,
        document,
        generation: before.generation,
        tree: before.tree,
        selection: before.selection,
        world,
        branches,
        nodes,
        hidden,
        before,
    };
    let pending = Pending::new(info, fingerprint, plan, reply);
    match session.enqueue_delete(pending) {
        Ok(()) => Ok(DeleteStart::Waiting(request)),
        Err(receipt) => Ok(DeleteStart::Done(receipt.json())),
    }
}
