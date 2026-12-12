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
struct Adapter(Arc<Commands>);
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
        let result = tokio::select! {_ = ctx.ct.cancelled()=>Err(anyhow::anyhow!("请求已取消")),r=self.0.call(Source::Automation,&p.name,p.arguments.unwrap_or_default().into())=>r};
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
        let mut changes = self.0.subscribe();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                if ctx.peer.notify_tool_list_changed().await.is_err() {
                    break;
                }
            }
        });
    }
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
        let server = Adapter(c.commands.clone());
        let closed = c.disconnected.clone();
        let task = tokio::spawn(async move {
            match server.serve(rmcp::transport::stdio()).await {
                Ok(service) => {
                    let _ = service.waiting().await;
                }
                Err(e) => eprintln!("MCP: {e}"),
            };
            closed();
        });
        ctx.effect_sync(move || task.abort())?;
        Ok(())
    }
}
