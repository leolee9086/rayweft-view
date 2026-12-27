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
fn both() -> Space {
    Source::Local.region().union(&Source::Automation.region())
}
fn universe() -> Space {
    region(both(), object())
}
/// 默认命令对两个入口使用同一条路由。仅在宿主能力确实不对等时声明例外。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Only {
    pub source: Source,
    pub reason: &'static str,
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
    pub only: Option<Only>,
    // 窗口命令可携带有类型的本地端点。注册表不依赖窗口库，元数据也不会进入 MCP schema。
    local: Option<Arc<dyn std::any::Any + Send + Sync>>,
    run: Option<Box<dyn Fn(Value) -> Task + Send + Sync>>,
}
impl Route {
    pub fn accepts_json(&self) -> bool {
        self.run.is_some()
    }
    fn json<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        name: &'static str,
        description: &'static str,
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<Self> {
        let schema = schemars::schema_for!(A).to_value();
        ensure!(schema["type"] == "object", "命令参数必须为对象");
        Ok(Self {
            name,
            description,
            schema: schema.as_object().unwrap().clone(),
            only: None,
            local: None,
            run: Some(Box::new(move |value| match serde_json::from_value(value) {
                Ok(args) => Box::pin(handler(args)),
                Err(e) => Box::pin(async move { Err(e.into()) }),
            })),
        })
    }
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
    /// 注册一次，GUI 和 MCP 共享契约、处理器与插件寿命。
    pub fn register<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<()> {
        self.split(ctx, name, description, object(), handler)
    }
    /// 同名命令按嵌套参数分给不同插件。两端同样分流，缺口拒绝执行。
    pub fn split<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        args: Space,
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<()> {
        self.install(ctx, args, Route::json(name, description, handler)?)
    }
    /// 给共享命令附加事件线程的类型化端点，快捷键不需要绕行 JSON。
    pub fn register_with_binding<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        endpoint: Arc<impl Send + Sync + 'static>,
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<()> {
        let mut route = Route::json(name, description, handler)?;
        route.local = Some(endpoint);
        self.install(ctx, object(), route)
    }
    /// 显式的单端 JSON 命令；来源限制同时作用于发现与执行。
    pub fn register_only<
        A: JsonSchema + DeserializeOwned + Send + 'static,
        F: Future<Output = Result<Output>> + Send + 'static,
    >(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        only: Only,
        handler: impl Fn(A) -> F + Send + Sync + 'static,
    ) -> Result<()> {
        let mut route = Route::json(name, description, handler)?;
        route.only = Some(only);
        self.install(ctx, object(), route)
    }
    /// 必须由本机事件驱动的手势没有 JSON 处理器，不能伪装成可调用的工具。
    pub fn register_local_only(
        self: &Arc<Self>,
        ctx: &Context,
        name: &'static str,
        description: &'static str,
        reason: &'static str,
        endpoint: impl Send + Sync + 'static,
    ) -> Result<()> {
        let route = Route {
            name,
            description,
            schema: Map::new(),
            only: Some(Only {
                source: Source::Local,
                reason,
            }),
            local: Some(Arc::new(endpoint)),
            run: None,
        };
        self.install(ctx, object(), route)
    }
    fn install(self: &Arc<Self>, ctx: &Context, args: Space, route: Route) -> Result<()> {
        let route = Arc::new(route);
        let name = route.name;
        ensure!(
            !name.is_empty()
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "无效命令名: {name}"
        );
        let sources = match route.only {
            Some(only) => {
                ensure!(
                    !only.reason.trim().is_empty(),
                    "单端命令必须说明原因: {name}"
                );
                only.source.region()
            }
            None => both(),
        };
        let mut routes = self.routes.write().unwrap();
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
        self.dispatch(source, name, args, None).await
    }

    /// GUI 从展示契约到点击执行可能间隔很久。若插件已被同名替换，旧草稿不能提交给新处理器。
    pub async fn call_listed(
        &self,
        source: Source,
        shown: &Arc<Route>,
        args: Value,
    ) -> Result<Output> {
        self.dispatch(source, shown.name, args, Some(shown)).await
    }

    async fn dispatch(
        &self,
        source: Source,
        name: &str,
        args: Value,
        shown: Option<&Arc<Route>>,
    ) -> Result<Output> {
        // 业务执行（包括递归调用其他命令）期间绝不持有注册表锁。
        let mut input = json!({"source":source.key(),"args":null});
        input["args"] = args;
        let route = {
            let routes = self.routes.read().unwrap();
            let router = routes.get(name).context("未知命令")?;
            if let Some(shown) = shown {
                // split 的代表行不一定是本次命中的分支，按展示入口核对后仍按参数分派。
                let filter = region(source.region(), object());
                ensure!(
                    router
                        .entries()
                        .find(|(s, _)| s.overlaps(&filter))
                        .is_some_and(|(_, r)| Arc::ptr_eq(r, shown)),
                    "命令已经更换，请重新选择"
                );
            }
            router
                .resolve(&input)
                .map_err(|_| anyhow::anyhow!("无权调用或参数未匹配"))?
                .clone()
        };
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
