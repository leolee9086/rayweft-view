//! 仅供 tools/check_collaboration.py 的子进程使用。事件循环和 Host 都走正式路径，
//! 人的操作从测试进程的 stdin 转为主线程事件，不碰现有窗口、鼠标或键盘。
use super::Intent;
use crate::{App, EventLoopProxy, Message};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{ffi::OsString, io::BufRead, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(std::env::var_os("RAYWEFT_COLLAB_HOME").expect("需要独立的测试目录"))
}

pub(crate) fn args() -> impl Iterator<Item = OsString> {
    [
        "--light-rig".into(),
        root().join("lights.json").into_os_string(),
        root().into_os_string(),
        "tests/fixtures/clip-twins.usda".into(),
    ]
    .into_iter()
}

#[test]
#[ignore = "由 tools/check_collaboration.py 成对启动，需要 Windows 和硬件光追"]
fn collaboration_window_fixture() {
    assert!(root().join("lights.json").is_file());
    crate::main().unwrap();
}

pub(crate) fn listen(proxy: EventLoopProxy<Message>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line == "quit" {
                break;
            }
            let event = Message::Execute(Box::new(move |app| {
                let reply = human(app, &line).unwrap_or_else(|e| json!({"error":format!("{e:#}")}));
                std::println!("FIXTURE {reply}");
            }));
            if proxy.send_event(event).is_err() {
                return;
            }
        }
        let _ = proxy.send_event(Message::Disconnect);
    });
}

fn human(app: &mut App, line: &str) -> Result<Value> {
    if app.loading || app.active.is_none() || app.view.is_none() {
        return Ok(json!({"ready":false}));
    }
    // 隐藏窗口未必收到 RedrawRequested，不能依赖首帧呈现来启动灯具绑定。
    // 复用正常的后台建场和 Traced 回执，等绑定完成再向脚本声明就绪。
    if app.view.as_ref().is_some_and(|v| v.trace.is_none()) {
        app.build_rt();
        return Ok(json!({"ready":false}));
    }
    let view = app.view.as_mut().unwrap();
    if view.panel.is_none() {
        view.toggle_panel(true);
    }
    let (op, arg) = line.split_once(' ').unwrap_or((line, ""));
    let controls = &mut view.panel.as_mut().unwrap().collaboration;
    let model = app.active.as_mut().unwrap();
    let w = &mut model._document.world;
    match op {
        "status" => {}
        "enable" => controls.intent = Some(Intent::Enable),
        "disconnect" => controls.intent = Some(Intent::Disconnect),
        "disable" => controls.intent = Some(Intent::Disable),
        "accept" | "reject" => {
            let approval = controls.approval.as_ref().context("没有请求")?;
            ensure!(approval.request == arg, "请求已更换");
            controls.intent = Some(Intent::Decide {
                session: approval.session,
                request: arg.into(),
                approved: op == "accept",
            });
        }
        "rotate" => model.camera.rotate(40., 30.),
        "select" => {
            let id = app.transforms.resolve(w, arg)?;
            app.trees.select(w, id)?;
        }
        "hide" | "show" => {
            use rayweft_view::display::{self, Edit, Rule};
            let id = app.transforms.resolve(w, arg)?;
            let rule = if op == "hide" { Rule::Hide } else { Rule::Show };
            let action = crate::transform_panel::Action::Operation(display::operation(
                w,
                Edit::Set(vec![id], rule),
            ));
            let api = app.transforms.clone();
            let document = model.id;
            crate::automation::execute_transform(app, document, &api, action)?;
        }
        "begin" => app.transforms.begin(w, app.transforms.resolve(w, arg)?)?,
        "cancel" => {
            app.transforms.cancel(w)?;
        }
        "save" => {
            let export = model.export_snapshot(None, &view.window)?;
            export.save(&root().join("after.usdz"))?;
        }
        "reload" => {
            let path = model.path.clone();
            app.open(path);
            return Ok(json!({"ready":false}));
        }
        _ => anyhow::bail!("未知测试操作"),
    }
    app.finish_collaboration();
    app.sync_collaboration();
    let panel = app.view.as_ref().unwrap().panel.as_ref().unwrap();
    let status = &panel.collaboration.status;
    let camera = app.active.as_ref().unwrap().camera.world_matrix();
    Ok(json!({
        "ready":true, "instance":status.instance, "enabled":status.enabled,
        "attached":status.attached, "camera":camera.to_cols_array(),
        "pending":panel.collaboration.approval.as_ref().map(|p| &p.request),
        "error":panel.collaboration.error.as_ref().or(status.error.as_ref()),
    }))
}
