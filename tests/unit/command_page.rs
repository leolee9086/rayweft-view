//! 一条实际注册，走内存字节流上的 MCP 和无桌面的真实 egui 绘制、搜索、输入、执行和回执。
use super::{click, frame, label, ui_context};
use crate::input::commands::{Page, Request};
use anyhow::Result;
use cordis_commands::{Commands, Output, Source};
use egui::{Event, FullOutput};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

struct Client(BufReader<DuplexStream>);
impl Client {
    async fn send(&mut self, message: Value) -> Result<()> {
        self.0
            .get_mut()
            .write_all(format!("{message}\n").as_bytes())
            .await?;
        Ok(())
    }
    async fn rpc(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        loop {
            let mut line = String::new();
            anyhow::ensure!(self.0.read_line(&mut line).await? > 0, "MCP 已断开");
            let response: Value = serde_json::from_str(&line)?;
            if response["id"] == id {
                assert!(response["error"].is_null(), "{response}");
                return Ok(response["result"].clone());
            }
        }
    }
}

#[derive(schemars::JsonSchema, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    value: Option<u32>,
}

struct Gui {
    page: Page,
    ctx: egui::Context,
    request: Option<Request>,
}

impl Gui {
    fn draw(&mut self, events: Vec<Event>) -> FullOutput {
        frame(&self.ctx, [410., 660., 1.], events, |ui| {
            if let Some(request) = self.page.show(ui) {
                assert!(
                    self.request.replace(request).is_none(),
                    "一次点击只允许投递一次"
                );
            }
        })
    }
    fn click(&mut self, text: &str) {
        let pos = label(&self.draw(vec![]), text).center();
        self.draw(click(pos));
    }
    fn replace(&mut self, text: &str) {
        self.draw(vec![
            Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            Event::Text(text.into()),
        ]);
    }
    async fn run(&mut self, bus: &Arc<Commands>) {
        self.click("执行命令");
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.request.take().unwrap().start(
            &tokio::runtime::Handle::current(),
            bus.clone(),
            move |reply| {
                let _ = tx.send(reply);
            },
        );
        label(&self.draw(vec![]), "正在执行");
        self.click("执行命令");
        assert!(self.request.is_none());
        self.page.finish(rx.await.unwrap());
    }
}

#[tokio::test]
async fn command_page_and_mcp_share_discovery_calls_and_errors() -> Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(15), paired()).await??;
    Ok(())
}

async fn paired() -> Result<()> {
    let ctx = cordis::Context::new();
    let bus = Arc::new(Commands::default());
    let value = Arc::new(AtomicU32::new(5));
    let state = value.clone();
    bus.register(
        &ctx,
        "probe_level",
        "查询或设置档位",
        move |data: Set| {
            let state = state.clone();
            async move {
                if let Some(v) = data.value {
                    anyhow::ensure!(v <= 100, "档位超出范围");
                    state.store(v, Ordering::Relaxed);
                }
                Ok(Output::Json(json!({"level":state.load(Ordering::Relaxed)})))
            }
        },
    )?;
    bus.register_local_only(&ctx, "probe_hold", "临时按住", "物理按键释放", ())?;
    let (client, stream) = tokio::io::duplex(32 * 1024);
    let server = tokio::spawn(cordis_mcp::serve(bus.clone(), tokio::io::split(stream)));
    let mut client = Client(BufReader::new(client));
    client.rpc(1, "initialize", json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}})).await?;
    client
        .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await?;
    let list = client.rpc(2, "tools/list", json!({})).await?;
    let routes = bus.list(Source::Local);
    assert_eq!(list["tools"].as_array().unwrap().len(), 1);
    let shown = routes.iter().find(|r| r.name == "probe_level").unwrap();
    let tool = &list["tools"][0];
    assert_eq!(tool["name"], shown.name);
    assert_eq!(tool["description"], shown.description);
    assert_eq!(tool["inputSchema"], json!(shown.schema));
    let mut gui = Gui {
        page: Page::default(),
        ctx: ui_context(),
        request: None,
    };
    gui.page.refresh(&routes);
    gui.draw(vec![]);
    gui.click("probe_hold");
    label(&gui.draw(vec![]), "物理按键释放");
    gui.click("搜索命令名或说明");
    gui.draw(vec![Event::Text("档位".into())]);
    gui.click("probe_level");
    label(&gui.draw(vec![]), "GUI 与 MCP 共用");
    // MCP 修改，GUI 空对象读取，最后在界面上核对真实回执。
    let set = client
        .rpc(
            3,
            "tools/call",
            json!({"name":"probe_level","arguments":{"value":37}}),
        )
        .await?;
    assert_eq!(set["content"][0]["text"], r#"{"level":37}"#);
    gui.run(&bus).await;
    label(&gui.draw(vec![]), "37");
    gui.click("{}");
    gui.replace(r#"{"value":64}"#);
    gui.run(&bus).await;
    label(&gui.draw(vec![]), "64");
    let get = client
        .rpc(
            4,
            "tools/call",
            json!({"name":"probe_level","arguments":{}}),
        )
        .await?;
    assert_eq!(get["content"][0]["text"], r#"{"level":64}"#);
    gui.click(r#"{"value":64}"#);
    gui.replace(r#"{"value":101}"#);
    gui.run(&bus).await;
    label(&gui.draw(vec![]), "档位超出范围");
    let fail = client
        .rpc(
            5,
            "tools/call",
            json!({"name":"probe_level","arguments":{"value":101}}),
        )
        .await?;
    assert_eq!(fail["isError"], true);
    assert_eq!(fail["content"][0]["text"], "档位超出范围");
    assert_eq!(value.load(Ordering::Relaxed), 64);
    drop(client);
    server.await??;
    Ok(())
}
