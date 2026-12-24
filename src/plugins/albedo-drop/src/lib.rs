//! 将命中的文档材质与图片组合成一条服务命令，不访问 ECS 或 GPU。
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use rayweft_material_api::{Edit, Materials};
use std::{path::Path, sync::Arc};
pub struct DropPlugin;
pub struct ImageDrop(pub Arc<Materials>);
impl Service for ImageDrop {
    const NAME: &'static str = "rayweft/drop/albedo";
}
impl Plugin for DropPlugin {
    type Config = Arc<Materials>;
    type Input = Arc<Materials>;
    type PrepareError = std::convert::Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, config: Self::Config) -> Result<Self::Input, Self::PrepareError> {
        Ok(config)
    }
    async fn apply(&self, ctx: Context, api: &Self::Input) -> Result<(), Self::ApplyError> {
        let _p = ctx.provide(Arc::new(ImageDrop(api.clone())))?;
        Ok(())
    }
}
impl ImageDrop {
    /// 由宿主提供本次导入的解码能力，先验证目标再读取贴图。
    pub fn load(
        &self,
        document: u64,
        index: usize,
        path: &Path,
        decode: impl FnOnce(&Path) -> anyhow::Result<Arc<image::RgbaImage>>,
    ) -> anyhow::Result<()> {
        let edit = self.decode(document, index, path, decode)?;
        self.0.submit(document, edit)
    }

    /// 异步宿主先取得数据，再在事件线程核对目标版本并提交；解码线程不持有编辑权。
    pub fn decode(
        &self,
        document: u64,
        index: usize,
        path: &Path,
        decode: impl FnOnce(&Path) -> anyhow::Result<Arc<image::RgbaImage>>,
    ) -> anyhow::Result<Edit> {
        let snap = self
            .0
            .0
            .snapshot()
            .ok_or_else(|| anyhow::anyhow!("材质尚未就绪"))?;
        anyhow::ensure!(
            snap.document == document && index < snap.entries.len(),
            "材质已失效"
        );
        anyhow::ensure!(snap.enabled, "请先启用材质覆盖");
        let pixels = decode(path)?;
        let label = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Ok(Edit::Albedo {
            index,
            label,
            pixels,
        })
    }
}
