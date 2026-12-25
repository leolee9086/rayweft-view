//! 模型导入插件。每个格式仅负责把文件转换为场景和渲染资产，窗口不感知格式。
use crate::{scene::Document, texture_plugins::Snapshot};
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use std::{convert::Infallible, path::Path, sync::Arc};

pub trait ModelFormat: Send + Sync + 'static {
    fn extensions(&self) -> &'static [&'static str];
    /// 格式实现仅消费宿主为本次导入冻结的能力。进度通知不要求持有窗口。
    fn import(
        &self,
        path: &Path,
        textures: &Snapshot<'_>,
        notify: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document>;
    /// 支持早期边界的格式可在同一次导入中推送估计尺寸。其他格式仍有即时定位框。
    fn progressive(
        &self,
        path: &Path,
        textures: &Snapshot<'_>,
        notify: &(dyn Fn(&'static str) + Sync),
        _bounds: Option<&(dyn Fn(glam::Vec3) + Sync)>,
    ) -> Result<Document> {
        self.import(path, textures, notify)
    }
    fn open(&self, path: &Path) -> Result<Document> {
        self.open_reporting(path, &|_| {})
    }
    fn open_reporting(
        &self,
        path: &Path,
        notify: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document> {
        self.import(
            path,
            &crate::texture_plugins::Catalog::discover().snapshot()?,
            notify,
        )
    }
}
macro_rules! format_plugin {
    ($name:ident,$ext:literal,$load:path) => {
        #[derive(Default)]
        pub struct $name;
        impl ModelFormat for $name {
            fn extensions(&self) -> &'static [&'static str] {
                &[$ext]
            }
            fn import(
                &self,
                path: &Path,
                textures: &Snapshot<'_>,
                _: &(dyn Fn(&'static str) + Sync),
            ) -> Result<Document> {
                $load(path, textures)
            }
        }
    };
}
macro_rules! scene_plugin {
    ($name:ident, $ext:literal) => {
        #[derive(Default)]
        pub struct $name;
        impl ModelFormat for $name {
            fn extensions(&self) -> &'static [&'static str] {
                &[$ext]
            }
            fn import(
                &self,
                path: &Path,
                textures: &Snapshot<'_>,
                _: &(dyn Fn(&'static str) + Sync),
            ) -> Result<Document> {
                crate::formats::open_scene(path, textures)
            }
            fn progressive(
                &self,
                path: &Path,
                textures: &Snapshot<'_>,
                _: &(dyn Fn(&'static str) + Sync),
                bounds: Option<&(dyn Fn(glam::Vec3) + Sync)>,
            ) -> Result<Document> {
                crate::formats::open_progressive(path, textures, bounds)
            }
        }
    };
}
scene_plugin!(Glb, "glb");
scene_plugin!(Gltf, "gltf");
format_plugin!(Fbx, "fbx", crate::fbx::open);
format_plugin!(Obj, "obj", crate::formats::obj);
format_plugin!(Stl, "stl", crate::formats::stl);
format_plugin!(Ply, "ply", crate::formats::ply);
pub struct Importers {
    formats: Vec<Arc<dyn ModelFormat>>,
    pub textures: Arc<crate::texture_plugins::Catalog>,
}
impl Default for Importers {
    fn default() -> Self {
        Self::with_textures(crate::texture_plugins::Catalog::discover())
    }
}
impl Service for Importers {
    const NAME: &'static str = "rayweft/document/importers";
}
impl Importers {
    pub fn with_textures(textures: Arc<crate::texture_plugins::Catalog>) -> Self {
        Self {
            formats: Vec::new(),
            textures,
        }
    }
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
        self.open_progressive(path, notify, None)
    }
    pub fn open_progressive(
        &self,
        path: &Path,
        notify: &(dyn Fn(&'static str) + Sync),
        bounds: Option<&(dyn Fn(glam::Vec3) + Sync)>,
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
        plugin.progressive(path, &self.textures.snapshot()?, notify, bounds)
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
        formats.register(Glb).expect("GLB 插件冲突");
        formats.register(Gltf).expect("glTF 插件冲突");
        formats.register(Fbx).expect("FBX 插件冲突");
        formats.register(Obj).expect("OBJ 插件冲突");

        formats.register(Stl).expect("STL 插件冲突");
        formats.register(Ply).expect("PLY 插件冲突");
        // 便携目录中安装或移除插件后，重启即更新文件过滤器和所有导入入口。
        if let Some(reader) = crate::rhino::Rhino::discover() {
            formats.register(reader).expect("3DM 插件冲突");
        }
        if let Some(reader) = crate::sketchup::SketchUp::discover(ctx.clone()) {
            formats.register(reader).expect("SKP 插件冲突");
        }
        let _publication = ctx.provide(Arc::new(formats))?;
        Ok(())
    }
}
