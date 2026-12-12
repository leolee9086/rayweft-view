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
    pub fn accepts(&self, path: &Path) -> bool {
        path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp"
            )
        })
    }
    pub fn load(&self, document: u64, index: usize, path: &Path) -> anyhow::Result<()> {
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
        let pixels = image::ImageReader::open(path)?
            .with_guessed_format()?
            .decode()?
            .into_rgba8();
        let label = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.0.submit(
            document,
            Edit::Albedo {
                index,
                label,
                pixels: Arc::new(pixels),
            },
        )
    }
}
