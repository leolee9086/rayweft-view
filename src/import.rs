//! Cordis controls the availability of the importer, never the ECS world lock.
use crate::scene::Document;
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use std::{convert::Infallible, path::Path, sync::Arc};

pub struct GlbImporter;
impl Service for GlbImporter {
    const NAME: &'static str = "rayweft/document/glb";
}
impl GlbImporter {
    // 调用方在导入线程执行，World 整体交给窗口线程。
    pub fn open(&self, path: &Path) -> anyhow::Result<Document> {
        Document::open(path)
    }
}
pub struct ImportPlugin;
impl Plugin for ImportPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        // 发布由当前插件代次拥有，dispose 时由 Cordis 统一撤销。
        let _publication = ctx.provide(Arc::new(GlbImporter))?;
        Ok(())
    }
}
