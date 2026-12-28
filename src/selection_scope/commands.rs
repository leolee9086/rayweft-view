//! 快捷键、菜单、窗口自动化只做意图翻译，选区变更共享一个控制器。
use super::{App, Edit, SelectionMode, Trees};
use crate::{
    automation::{Main, navigation::SCENE},
    input::{Binding, CTRL, Trigger, key, mouse},
    viewport_context::{Item, State},
};
use anyhow::{Context as _, Result, ensure};
use cordis::Context;
use cordis_commands::{Commands, Output};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use winit::{event::MouseButton, keyboard::KeyCode};

pub(crate) fn navigation_menu(ctx: &Context, bus: &Arc<Commands>, _: &()) -> Result<()> {
    Item {
        group: 10,
        order: 10,
        state: |app, subject| {
            if let (Some(hit), Some(model)) = (subject.hit, &app.active) {
                let w = &model._document.world;
                if Trees.mode(w) == SelectionMode::Hierarchical
                    && (hit.entity != hit.target || Trees.can_enter(w, hit.target))
                {
                    return State::Enabled;
                }
            }
            State::Hidden
        },
        run: |app, subject| {
            let id = subject.hit.context("未命中组合")?.target;
            app.scope_edit(Edit::Enter(id))?;
            Ok(())
        },
    }
    .mount(ctx, bus, "viewport.scope.enter", "进入组合")?;
    Item {
        group: 10,
        order: 20,
        state: |_, s| {
            if s.depth > 0 {
                State::Enabled
            } else {
                State::Hidden
            }
        },
        run: |app, _| app.scope_edit(Edit::Leave(None)).map(drop),
    }
    .mount(ctx, bus, "viewport.scope.leave", "退出一级")?;
    Item {
        group: 10,
        order: 30,
        state: |_, s| {
            if s.depth > 1 {
                State::Enabled
            } else {
                State::Hidden
            }
        },
        run: |app, _| app.scope_edit(Edit::Leave(Some(0))).map(drop),
    }
    .mount(ctx, bus, "viewport.scope.root", "回到场景")
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Intent {
    Query,
    Mode(SelectionMode),
    Setting(super::Setting),
    Enter {
        entity: Option<String>,
    },
    Leave {
        depth: Option<usize>,
    },
    Pick {
        pixel: [f32; 2],
        #[serde(default)]
        toggle: bool,
        #[serde(default)]
        double: bool,
    },
    Clear,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScopeCommand {
    document: u64,
    /// 省略为查询。只对当前文档生效，实体句柄为十进制字符串。
    action: Option<Intent>,
}

pub(crate) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    Binding::on(
        "增减当前层选区",
        SCENE,
        Trigger::Click,
        [mouse(MouseButton::Left).with(CTRL)],
        |app: &mut App, _| app.selection_click(true),
    )
    .mount_local_only(
        ctx,
        bus,
        "selection_toggle",
        "以按下点拾取；自动化用 selection_scope 的 pick",
    )?;
    Binding::on(
        "退出一级组合",
        SCENE,
        Trigger::Press,
        [key(KeyCode::Escape)],
        |app: &mut App, _| {
            if let Some(model) = &app.active {
                let w = &model._document.world;
                if Trees.mode(w) == SelectionMode::Hierarchical && !Trees.scope(w).is_empty() {
                    app.scope_edit(Edit::Leave(None))?;
                }
            }
            Ok(())
        },
    )
    .mount_local_only(
        ctx,
        bus,
        "selection_leave",
        "仅场景焦点；手柄和对话框优先取消",
    )?;
    let host = host.clone();
    bus.register(ctx, "selection_scope", "窗口选择范围。省略 action 查询；例如 {mode:hierarchical}、{setting:{fade:true}}、{enter:{entity}}、{leave:{depth}}、{pick:{pixel,toggle,double}} 或 clear。深度 0 回到场景。",
        move |request: ScopeCommand| {
            let h = host.clone();
            async move { h.ask(move |app| apply(app, request)).await }
        })
}

fn apply(app: &mut App, request: ScopeCommand) -> Result<Output> {
    let model = app.active.as_mut().context("等待场景")?;
    ensure!(model.id == request.document && !app.loading, "文档已切换");
    let w = &mut model._document.world;
    Trees.sync_scope(w);
    let mut target = None;
    match request.action.unwrap_or(Intent::Query) {
        Intent::Query => {}
        Intent::Mode(mode) => {
            app.scope_edit(Edit::Mode(mode))?;
        }
        Intent::Setting(change) => app.change_selection_setting(change),
        Intent::Enter { entity } => {
            let id = if let Some(name) = entity {
                app.transforms.resolve(w, &name)?
            } else {
                Trees.selected(w).context("请先选中组合")?
            };
            app.scope_edit(Edit::Enter(id))?;
        }
        Intent::Leave { depth } => {
            app.scope_edit(Edit::Leave(depth))?;
        }
        Intent::Pick {
            pixel,
            toggle,
            double,
        } => {
            ensure!(!(toggle && double), "增减选择与双击不能同时请求");
            target = app.interactive_pick(pixel, toggle, Some(double))?;
        }
        Intent::Clear => {
            app.scope_edit(Edit::Clear)?;
        }
    }
    let w = &app.active.as_ref().context("等待文档")?._document.world;
    let handle = |id: bevy_ecs::entity::Entity| id.to_bits().to_string();
    Ok(Output::Json(json!({
        "document": request.document, "mode": Trees.mode(w),
        "path": Trees.scope(w).iter().copied().map(handle).collect::<Vec<_>>(),
        "selected": Trees.selected(w).map(handle), "target": target.map(handle),
        "members": Trees.members(w).map(handle).collect::<Vec<_>>(),
        "options": app.selection_scope.options(),
        "settings_error": app.selection_scope.settings.error().map(|e| e.as_ref()),
        "revision": Trees.selection_revision(w),
    })))
}
