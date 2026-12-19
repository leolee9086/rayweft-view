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
    fn resolve(&self, api: &Transforms, w: &World) -> Result<Entity> {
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

/// 只擦除贡献者操作的类型，不另建命令表，也不把闭包写入撤销栈。
type Apply = dyn FnOnce(&Transforms, &mut World, Entity, &mut Publish<'_>) -> Result<Update> + Send;

pub struct Operation {
    target: Target,
    apply: Box<Apply>,
}

impl Operation {
    pub fn new(
        target: Target,
        apply: impl FnOnce(&Transforms, &mut World, Entity, &mut Publish<'_>) -> Result<Update>
        + Send
        + 'static,
    ) -> Self {
        Self {
            target,
            apply: Box::new(apply),
        }
    }

    /// 停止预览或提交导航会改写世界。若需要先执行这些操作，先拒绝过期请求。
    pub fn validate(&self, api: &Transforms, w: &World) -> Result<()> {
        self.target.resolve(api, w).map(|_| ())
    }

    pub fn run(self, api: &Transforms, w: &mut World, publish: &mut Publish<'_>) -> Result<Update> {
        let id = self.target.resolve(api, w)?;
        (self.apply)(api, w, id, publish)
    }
}
