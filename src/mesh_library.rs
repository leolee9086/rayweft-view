//! 只延迟局部网格和切线的构建。所有图像在导入阶段已由统一注册表解析。
use anyhow::{Context, Result};
use bevy_ecs::prelude::{Component, Resource};
use std::sync::{Arc, Mutex, OnceLock};
use threert_render::scene::HostModel;

#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct MeshRef {
    pub library: usize,
    pub mesh: usize,
}

#[derive(Resource, Clone, Default)]
pub(crate) struct Libraries(pub Vec<Arc<Library>>);

pub(crate) struct Library {
    pub(crate) material_base: usize,
    pub(crate) default: usize,
    // 只留局部槽号；追加文档时只需平移 material_base，不复制贴图或重新解析光学参数。
    solid: Arc<[usize]>,
    source: Mutex<Option<threert_render::skin::ModelData>>,
    model: OnceLock<Result<HostModel, String>>,
}

impl Libraries {
    pub fn new(
        data: threert_render::skin::ModelData,
        originals: &crate::materials::Originals,
    ) -> Self {
        let solid = originals
            .0
            .iter()
            .filter_map(|(&id, recipe)| {
                let s = &recipe.settings;
                (s.transmission > 0. && !s.thin).then_some(id)
            })
            .collect();
        Self(vec![Arc::new(Library {
            material_base: 0,
            solid,
            default: data.0.materials().len(),
            source: Mutex::new(Some(data)),
            model: OnceLock::new(),
        })])
    }
}

impl Library {
    pub(crate) fn material(&self, index: Option<usize>) -> usize {
        self.material_base + index.unwrap_or(self.default)
    }

    pub(crate) fn solid_materials(&self) -> impl Iterator<Item = usize> + '_ {
        self.solid.iter().map(|i| self.material_base + i)
    }

    /// 一个库只有一个场景地址。已切和未切实例只按 mesh 编号区分。
    pub(crate) fn derived(&self, views: threert_render::skin::MeshViews) -> Result<Self> {
        let model = HostModel::register_views(views)?;
        Ok(Self {
            material_base: self.material_base,
            default: self.default,
            solid: self.solid.clone(),
            source: Mutex::new(None),
            model: OnceLock::from(Ok(model)),
        })
    }

    pub(crate) fn model(&self) -> Result<&HostModel> {
        self.model
            .get_or_init(|| self.build().map_err(|e| format!("{e:#}")))
            .as_ref()
            .map_err(|e| anyhow::anyhow!("网格库加载失败：{e}"))
    }
    pub fn uri(&self) -> Result<&str> {
        Ok(self.model()?.uri())
    }

    fn build(&self) -> Result<HostModel> {
        let data = self
            .source
            .lock()
            .map_err(|_| anyhow::anyhow!("网格库构建中断"))?
            .take()
            .context("缺少网格库源数据")?;
        HostModel::register_shared(data, true)
    }
}
