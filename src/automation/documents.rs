//! 给实体命令的最小窗口接口：只读查询或提交一次操作。窗口、出图锁、
//! 动画停播和历史回放都由宿主负责，贡献者无需持有 App 或面板动作。
use super::{Action, Main, execute_transform};
use anyhow::{Context, Result, ensure};
use bevy_ecs::{entity::Entity, world::World};
use cordis_commands::Output;
use rayweft_view::transforms::operation::Operation;

/// 命令只依赖这两个方法。窗口实现负责排队，无窗口的文档可以直接执行。
pub(super) trait EntityAccess: Clone + Send + Sync + 'static {
    fn read<T: Send + 'static>(
        &self,
        document: u64,
        handle: String,
        read: impl FnOnce(&World, Entity) -> Result<T> + Send + 'static,
    ) -> impl Future<Output = Result<T>> + Send;

    fn submit(
        &self,
        document: u64,
        operation: Operation,
    ) -> impl Future<Output = Result<Output>> + Send;
}

#[derive(Clone)]
pub(super) struct Documents(Main);

impl Documents {
    pub(super) fn new(main: Main) -> Self {
        Self(main)
    }
}

impl EntityAccess for Documents {
    async fn read<T: Send + 'static>(
        &self,
        document: u64,
        handle: String,
        read: impl FnOnce(&World, Entity) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.0
            .ask(move |app| {
                ensure!(!app.loading, "等待场景就绪");
                let model = app.active.as_ref().context("等待文档")?;
                ensure!(model.id == document, "文档已切换");
                let w = &model._document.world;
                read(w, app.transforms.resolve(w, &handle)?)
            })
            .await
    }

    async fn submit(&self, document: u64, operation: Operation) -> Result<Output> {
        self.0
            .ask(move |app| {
                let api = app.transforms.clone();
                execute_transform(app, document, &api, Action::Operation(operation))
            })
            .await
    }
}
