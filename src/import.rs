//! 模型导入插件。每个格式仅负责把文件转换为场景和渲染资产，窗口不感知格式。
use crate::scene::Document;
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use std::{convert::Infallible, path::Path, sync::Arc};

pub trait ModelFormat: Send + Sync + 'static {
    fn extensions(&self) -> &'static [&'static str];
    fn open(&self, path: &Path) -> Result<Document>;
    fn open_reporting(
        &self,
        path: &Path,
        _notify: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document> {
        self.open(path)
    }
}
#[derive(Default)]
pub struct Glb;
impl ModelFormat for Glb {
    fn extensions(&self) -> &'static [&'static str] {
        &["glb"]
    }
    fn open(&self, path: &Path) -> Result<Document> {
        crate::formats::open_scene(path, &crate::texture_plugins::Catalog::discover())
    }
}
#[derive(Default)]
pub struct Fbx;
impl ModelFormat for Fbx {
    fn extensions(&self) -> &'static [&'static str] {
        &["fbx"]
    }
    fn open(&self, path: &Path) -> Result<Document> {
        crate::fbx::open(path)
    }
}
macro_rules! format_plugin {
    ($name:ident,$ext:literal,$load:path) => {
        pub struct $name;
        impl ModelFormat for $name {
            fn extensions(&self) -> &'static [&'static str] {
                &[$ext]
            }
            fn open(&self, path: &Path) -> Result<Document> {
                $load(path)
            }
        }
    };
}
format_plugin!(Obj, "obj", crate::formats::obj);
format_plugin!(Gltf, "gltf", crate::formats::gltf);
format_plugin!(Stl, "stl", crate::formats::stl);
format_plugin!(Ply, "ply", crate::formats::ply);
pub struct Importers {
    formats: Vec<Arc<dyn ModelFormat>>,
    pub textures: Arc<crate::texture_plugins::Catalog>,
}
impl Default for Importers {
    fn default() -> Self {
        Self {
            formats: Vec::new(),
            textures: crate::texture_plugins::Catalog::discover(),
        }
    }
}
struct SceneFormat(Arc<crate::texture_plugins::Catalog>);
impl ModelFormat for SceneFormat {
    fn extensions(&self) -> &'static [&'static str] {
        &["gltf", "glb"]
    }
    fn open(&self, path: &Path) -> Result<Document> {
        crate::formats::open_scene(path, &self.0)
    }
}
impl Service for Importers {
    const NAME: &'static str = "rayweft/document/importers";
}
impl Importers {
    pub fn register(&mut self, plugin: impl ModelFormat) -> Result<()> {
        for ext in plugin.extensions() {
            ensure!(
                !ext.is_empty() && !self.extensions().any(|e| e.eq_ignore_ascii_case(ext)),
                "重复或空格式：{ext}"
            );
        }
        self.formats.push(Arc::new(plugin));
        Ok(())
    }
    pub fn extensions(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.formats
            .iter()
            .flat_map(|p| p.extensions().iter().copied())
    }
    pub fn open(&self, path: &Path) -> Result<Document> {
        self.open_reporting(path, &|_| {})
    }
    pub fn open_reporting(
        &self,
        path: &Path,
        notify: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document> {
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .context("缺少模型扩展名")?;
        let plugin = self
            .formats
            .iter()
            .find(|p| p.extensions().iter().any(|x| x.eq_ignore_ascii_case(ext)))
            .with_context(|| format!("不支持的模型格式：{ext}"))?;
        plugin.open_reporting(path, notify)
    }
}
// Cordis 持有完整的插件集合；加载失败不会发布半初始化的注册表。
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
        let mut formats = Importers::default();
        formats
            .register(crate::archive::Usd)
            .expect("OpenUSD 插件冲突");
        formats
            .register(SceneFormat(formats.textures.clone()))
            .expect("glTF 插件冲突");
        formats.register(Fbx).expect("FBX 插件冲突");
        formats.register(Obj).expect("OBJ 插件冲突");

        formats.register(Stl).expect("STL 插件冲突");
        formats.register(Ply).expect("PLY 插件冲突");
        // 便携目录中安装或移除插件后，重启即更新文件过滤器和所有导入入口。
        if let Some(reader) = crate::sketchup::SketchUp::discover(ctx.clone()) {
            formats.register(reader).expect("SKP 插件冲突");
        }
        let _publication = ctx.provide(Arc::new(formats))?;
        Ok(())
    }
}
