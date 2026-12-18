//! 命令按名称索引，每个命令内部以来源和嵌套参数构成状态空间。
//! 同一张表同时驱动发现和执行。注册属于贡献者作用域，不属于传输插件。
use anyhow::{Context as _, Result, ensure};
use calibur_rs::Router;
pub use calibur_rs::Space;
use cordis::{Context, Plugin, Service};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::json;
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, RwLock},
};
use tokio::sync::watch;
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Source {
    Local,
    Automation,
}
impl Source {
    fn key(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Automation => "automation",
        }
    }
    fn region(self) -> Space {
        Space::literal(self.key()).unwrap()
    }
}
fn region(source: Space, args: Space) -> Space {
    Space::object([("source", source), ("args", args)])
}
fn object() -> Space {
    Space::object(Vec::<(String, Space)>::new())
}
fn universe() -> Space {
    region(
        Source::Local.region().union(&Source::Automation.region()),
        object(),
    )
}
pub enum Output {
    Json(Value),
    Png(Vec<u8>),
}
type Task = Pin<Box<dyn Future<Output = Result<Output>> + Send>>;
pub struct Route {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Map<String, Value>,
    // 窗口命令可携带有类型的本地端点。注册表不依赖窗口库，元数据也不会进入 MCP schema。
    local: Option<Arc<dyn std::any::Any + Send + Sync>>,
    run: Option<Box<dyn Fn(Value) -> Task + Send + Sync>>,
}
impl Route {
    pub fn local<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.local.as_ref()?.downcast_ref()
    }
}
#[derive(Default)]
pub struct Commands {
    routes: RwLock<BTreeMap<&'static str, Router<Arc<Route>>>>,
    changes: watch::Sender<()>,
}
impl Service for Commands {
    const NAME: &'static str = "cordis/commands/v1";
}
impl Commands {
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }
    pub fn list(&self, source: Source) -> Vec<Arc<Route>> {
        self.routes
            .read()
            .unwrap()
            .values()
            .filter_map(|router| {
                let filter = region(source.region(), object());
                router
                    .entries()
                    .find(|(s, _)| s.overlaps(&filter))
                    .map(|(_, v)| v.clone())
            })
            .collect()
    }
    pub fn register<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        sources: &[Source],
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<()> {
        self.split(ctx, name, description, (sources, object()), handler)
    }
    /// 一个工具可以按嵌套参数分给不同插件。共享同一份公开参数契约，缺口拒绝执行。
    pub fn split<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        (sources, args): (&[Source], Space),
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<()> {
        self.mount(ctx, name, description, (sources, args), None, handler)
    }
    /// 普通命令和手势使用同一条路由、同一份作用域清理；业务层决定同步事件的数据类型。
    pub fn register_local<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        sources: &[Source],
        endpoint: impl Send + Sync + 'static,
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<()> {
        ensure!(sources.contains(&Source::Local), "本地端点必须声明本地来源");
        self.mount(
            ctx,
            name,
            description,
            (sources, object()),
            Some(Arc::new(endpoint)),
            handler,
        )
    }
    /// 只在宿主事件线程消费的端点（包括手势）。不暴露虚假的 JSON 执行器。
    pub fn register_endpoint(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        endpoint: impl Send + Sync + 'static,
    ) -> Result<()> {
        let route = Route {
            name,
            description,
            schema: Map::new(),
            local: Some(Arc::new(endpoint)),
            run: None,
        };
        self.install(ctx, (&[Source::Local], object()), route)
    }
    fn mount<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        (sources, args): (&[Source], Space),
        local: Option<Arc<dyn std::any::Any + Send + Sync>>,
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<()> {
        let schema = schemars::schema_for!(A).to_value();
        ensure!(schema["type"] == "object", "命令参数必须为对象");
        let route = Route {
            name,
            description,
            schema: schema.as_object().unwrap().clone(),
            local,
            run: Some(Box::new(move |value| match serde_json::from_value(value) {
                Ok(args) => Box::pin(handler(args)),
                Err(e) => Box::pin(async move { Err(e.into()) }),
            })),
        };
        self.install(ctx, (sources, args), route)
    }
    fn install(
        self: &Arc<Self>,
        ctx: &Context,
        (sources, args): (&[Source], Space),
        route: Route,
    ) -> Result<()> {
        let route = Arc::new(route);
        let name = route.name;
        ensure!(
            !sources.is_empty()
                && !name.is_empty()
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "无效命令名或空来源: {name}"
        );
        let mut routes = self.routes.write().unwrap();
        let sources = sources
            .iter()
            .fold(Space::empty(), |set, s| set.union(&s.region()));
        let pattern = region(sources.clone(), args);
        let mut router = routes
            .get(name)
            .cloned()
            .unwrap_or_else(|| Router::new(universe()));
        for (p, existing) in router.entries() {
            if p.overlaps(&region(sources.clone(), object())) {
                ensure!(
                    existing.schema == route.schema && existing.description == route.description,
                    "同一来源命令的描述和参数契约必须一致"
                );
            }
        }
        router
            .split(pattern, route.clone())
            .with_context(|| format!("注册失败: {name}"))?;
        let weak = Arc::downgrade(self);
        let owned = route.clone();
        ctx.effect_sync(move || {
            if let Some(bus) = weak.upgrade() {
                let mut table = bus.routes.write().unwrap();
                if let Some(router) = table.get_mut(name) {
                    router.retain(|r| !Arc::ptr_eq(r, &owned));
                    if router.entries().next().is_none() {
                        table.remove(name);
                    }
                }
                drop(table);
                bus.changes.send_replace(());
            }
        })?;
        routes.insert(name, router);
        drop(routes);
        self.changes.send_replace(());
        Ok(())
    }
    pub async fn call(&self, source: Source, name: &str, args: Value) -> Result<Output> {
        // 业务执行（包括递归调用其他命令）期间绝不持有注册表锁。
        let mut input = json!({"source":source.key(),"args":null});
        input["args"] = args;
        let route = self
            .routes
            .read()
            .unwrap()
            .get(name)
            .context("未知命令")?
            .resolve(&input)
            .map_err(|_| anyhow::anyhow!("无权调用或参数未匹配"))?
            .clone();
        let run = route
            .run
            .as_ref()
            .context("此端点由本地事件驱动，不接受 JSON 调用")?;
        run(input["args"].take()).await
    }
}
pub struct CommandPlugin;
impl Plugin for CommandPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = cordis::service::ServicePublishError;
    fn prepare(&self, _: ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let _service = ctx.provide(Arc::new(Commands::default()))?;
        Ok(())
    }
}
