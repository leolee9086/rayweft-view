//! 只做协议映射。没有查看器、文件系统、窗口或业务依赖。
use base64::{Engine, engine::general_purpose::STANDARD};
use cordis::{Context, Plugin};
use cordis_commands::{Commands, Output, Route, Source};
use rmcp::{
    RoleServer, ServerHandler, ServiceExt,
    model::*,
    service::{NotificationContext, RequestContext},
};
use std::sync::Arc;
struct Adapter(Arc<Commands>, std::sync::OnceLock<tokio::task::AbortHandle>);

impl Drop for Adapter {
    fn drop(&mut self) {
        // 一条连接只持有一个目录变更订阅，断开后不等下一次插件装卸再回收。
        if let Some(task) = self.1.get() {
            task.abort();
        }
    }
}
fn tool(r: Arc<Route>) -> Tool {
    Tool::new(r.name, r.description, r.schema.clone())
}
impl ServerHandler for Adapter {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
    }
    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.0
            .list(Source::Automation)
            .into_iter()
            .find(|r| r.name == name)
            .map(tool)
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.0
                .list(Source::Automation)
                .into_iter()
                .map(tool)
                .collect(),
        ))
    }
    async fn call_tool(
        &self,
        p: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result = tokio::select! {
            biased;
            _ = ctx.ct.cancelled() => Err(anyhow::anyhow!("请求已取消")),
            r = self.0.call(Source::Automation, &p.name, p.arguments.unwrap_or_default().into()) => r,
        };
        Ok(match result {
            Ok(Output::Json(v)) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
            Ok(Output::Png(bytes)) => CallToolResult::success(vec![ContentBlock::image(
                STANDARD.encode(bytes),
                "image/png",
            )]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))]),
        }
        .into())
    }
    async fn on_initialized(&self, ctx: NotificationContext<RoleServer>) {
        self.1.get_or_init(|| {
            let mut changes = self.0.subscribe();
            tokio::spawn(async move {
                while changes.changed().await.is_ok() {
                    if ctx.peer.notify_tool_list_changed().await.is_err() {
                        break;
                    }
                }
            })
            .abort_handle()
        });
    }
}
/// 标准输入输出和嵌入式宿主共用同一个协议适配器。传输只负责字节流。
pub async fn serve(
    commands: Arc<Commands>,
    transport: (
        impl tokio::io::AsyncRead + Unpin + Send + 'static,
        impl tokio::io::AsyncWrite + Unpin + Send + 'static,
    ),
) -> anyhow::Result<()> {
    Adapter(commands, Default::default())
        .serve(transport)
        .await?
        .waiting()
        .await?;
    Ok(())
}

/// 允许嵌入式宿主立即收回授权。连接断开时不能只靠 EOF：协议库会先排空响应，
/// 排队的命令可能仍在等待窗口。先取消所有子请求，再等待传输释放。
pub async fn serve_until(
    commands: Arc<Commands>,
    transport: (
        impl tokio::io::AsyncRead + Unpin + Send + 'static,
        impl tokio::io::AsyncWrite + Unpin + Send + 'static,
    ),
    shutdown: impl std::future::Future<Output = ()> + Send,
) -> anyhow::Result<()> {
    tokio::pin!(shutdown);
    let running = tokio::select! {
        biased;
        _ = &mut shutdown => return Ok(()),
        ready = Adapter(commands, Default::default()).serve(transport) => ready?,
    };
    let token = running.cancellation_token();
    let wait = running.waiting();
    tokio::pin!(wait);
    tokio::select! {
        biased;
        _ = &mut shutdown => {
            token.cancel();
            wait.await?;
        }
        done = &mut wait => { done?; }
    }
    Ok(())
}

pub struct Stdio;
pub struct Options {
    pub commands: Arc<Commands>,
    pub disconnected: Arc<dyn Fn() + Send + Sync>,
}
impl Plugin for Stdio {
    type Config = Options;
    type Input = Options;
    type PrepareError = std::convert::Infallible;
    type ApplyError = cordis::effect::EffectRegistrationError;
    fn prepare(&self, c: Options) -> Result<Options, Self::PrepareError> {
        Ok(c)
    }
    async fn apply(&self, ctx: Context, c: &Options) -> Result<(), Self::ApplyError> {
        let commands = c.commands.clone();
        let closed = c.disconnected.clone();
        let task = tokio::spawn(async move {
            if let Err(e) = serve(commands, rmcp::transport::stdio()).await {
                eprintln!("MCP: {e:#}");
            }
            closed();
        });
        ctx.effect_sync(move || task.abort())?;
        Ok(())
    }
}
