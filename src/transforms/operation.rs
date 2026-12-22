//! 插件只能在文档线程交出的一次借用内操作实体。请求可跨线程排队，
//! 不能持有 World、窗口或后端；历史只保留由 Transforms 写入的数据。
use super::{SceneChange, Transforms};
use anyhow::{Context, Result, ensure};
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};

pub type Update = (usize, bool);
pub type Publish<'a> = dyn FnMut(&mut World, SceneChange) -> Result<Update> + 'a;

/// UI 持有文档世界和原生实体；跨进程句柄由外层文档编号限定。
pub enum Target {
    Local(WorldId, Entity),
    Handle(String),
}

impl Target {
    pub(super) fn resolve(&self, api: &Transforms, w: &World) -> Result<Entity> {
        match self {
            Self::Handle(s) => api.resolve(w, s),
            Self::Local(world, id) => {
                ensure!(w.id() == *world, "文档已切换");
                w.get::<super::Node>(*id).context("节点已移除")?;
                Ok(*id)
            }
        }
    }
}

/// 返回创建的实体，宿主可在事务成功后选中它。重放历史时只走发布回调。
pub struct Outcome {
    pub created: Option<Entity>,
    pub update: Update,
}

/// 插件可提交面向整份文档的请求。预检只读，供宿主在停止动画或提交导航前使用。
/// 正常编辑直接执行；请求实现负责在文档线程依据当前状态解析引用。
pub trait Request: Send {
    fn validate(&self, api: &Transforms, w: &World) -> Result<()>;
    fn execute(
        self: Box<Self>,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> Result<Outcome>;
}

/// 只擦除贡献者操作的类型，不另建命令表，也不把闭包写入撤销栈。
pub struct Operation(Box<dyn Request>);

struct Edit<F> {
    target: Target,
    apply: F,
}

impl<F> Request for Edit<F>
where
    F: FnOnce(&Transforms, &mut World, Entity, &mut Publish<'_>) -> Result<Update> + Send,
{
    fn validate(&self, api: &Transforms, w: &World) -> Result<()> {
        self.target.resolve(api, w).map(drop)
    }

    fn execute(
        self: Box<Self>,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> Result<Outcome> {
        let id = self.target.resolve(api, w)?;
        Ok(Outcome {
            created: None,
            update: (self.apply)(api, w, id, publish)?,
        })
    }
}

impl Operation {
    pub fn document(request: impl Request + 'static) -> Self {
        Self(Box::new(request))
    }

    pub fn new(
        target: Target,
        apply: impl FnOnce(&Transforms, &mut World, Entity, &mut Publish<'_>) -> Result<Update>
        + Send
        + 'static,
    ) -> Self {
        Self::document(Edit { target, apply })
    }

    pub fn validate(&self, api: &Transforms, w: &World) -> Result<()> {
        self.0.validate(api, w)
    }

    pub fn execute(
        self,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> Result<Outcome> {
        self.0.execute(api, w, publish)
    }

    pub fn run(self, api: &Transforms, w: &mut World, publish: &mut Publish<'_>) -> Result<Update> {
        Ok(self.execute(api, w, publish)?.update)
    }
}
