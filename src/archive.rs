//! 原生 OpenUSD 与 MaterialX 交换。直接使用 ECS 不可变快照，不启动外部解释器。
use crate::{
    import::ModelFormat,
    native::Label,
    scene::{Document, Geometry, Node, Primitive},
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Entity, Resource, World};
use rayweft_material_api::{Recipe, Settings};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path, sync::Arc};
#[derive(Resource, Clone)]
pub struct Contents {
    pub enabled: bool,
    pub items: Vec<(usize, String, Recipe)>,
}
#[derive(Serialize, Deserialize)]
struct Look {
    name: String,
    settings: Settings,
    maps: [Option<usize>; 8],
}
#[derive(Serialize)]
struct Object {
    name: String,
    parent: Option<usize>,
    matrix: [f32; 16],
    mesh: Option<usize>,
}
pub struct Export {
    contents: Contents,
    nodes: Vec<Object>,
    meshes: Vec<Geometry>,
}
#[path = "plugins/standards/mod.rs"]
mod standards;
impl Export {
    /// 仅复制节点和共享引用。即使保存期间切换模型，后台仍持有完整快照。
    pub fn capture(world: &mut World, contents: Contents, model: bool) -> Result<Self> {
        let mut out = Self {
            contents,
            nodes: vec![],
            meshes: vec![],
        };
        if !model {
            ensure!(out.contents.items.len() == 1, "需要一个材质");
            return Ok(out);
        }
        let mut q = world.query::<(Entity, &Node, Option<&Label>, Option<&Geometry>)>();
        let ids: HashMap<_, _> = q
            .iter(world)
            .enumerate()
            .map(|(i, (id, ..))| (id, i))
            .collect();
        let mut slots = HashMap::new();
        for (_, n, label, g) in q.iter(world) {
            let mesh = g.map(|g| {
                *slots
                    .entry(Arc::as_ptr(&g.0) as *const Primitive)
                    .or_insert_with(|| {
                        out.meshes.push(g.clone());
                        out.meshes.len() - 1
                    })
            });
            let parent = n
                .parent
                .map(|p| ids.get(&p).copied().context("无效父节点"))
                .transpose()?;
            out.nodes.push(Object {
                name: label.map(|v| v.0.to_string()).unwrap_or_default(),
                matrix: n.local.to_cols_array(),
                mesh,
                parent,
            });
        }
        ensure!(!out.meshes.is_empty(), "没有可导出的几何");
        Ok(out)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            if self.nodes.is_empty() {
                ext == "mtlx"
            } else {
                matches!(ext.as_str(), "usd" | "usdc" | "usda" | "usdz")
            },
            "请选择匹配的标准文件扩展名"
        );
        ensure!(!path.exists(), "目标已存在，请使用新文件名");
        let dir = tempfile::tempdir_in(path.parent().context("目标目录缺失")?)?;
        let mut textures = HashMap::new();
        let mut looks = Vec::new();
        let mut lookup = HashMap::new();
        for (id, name, r) in &self.contents.items {
            crate::materials::validate(&r.settings)?;
            let mut maps = [None; 8];
            for (k, img) in r.maps.iter().enumerate() {
                if let Some(img) = img {
                    let slot = textures.len();
                    let key = Arc::as_ptr(img);
                    if let std::collections::hash_map::Entry::Vacant(e) = textures.entry(key) {
                        img.save(dir.path().join(format!("t{slot}.png")))?;
                        e.insert(slot);
                    }
                    maps[k] = Some(textures[&key]);
                }
            }
            lookup.insert(*id, looks.len());
            looks.push(Look {
                name: name.clone(),
                settings: r.settings.clone(),
                maps,
            });
        }
        standards::publish(self, &looks, &lookup, dir.path(), path, &ext)
    }
}
pub fn load_material(path: &Path) -> Result<Recipe> {
    load_material_with(
        path,
        &crate::texture_plugins::Catalog::discover().snapshot()?,
    )
}
pub fn load_material_with(
    path: &Path,
    textures: &crate::texture_plugins::Snapshot<'_>,
) -> Result<Recipe> {
    standards::material(path, textures)
}
pub struct Usd;
impl ModelFormat for Usd {
    fn extensions(&self) -> &'static [&'static str] {
        &["usd", "usdc", "usda", "usdz"]
    }
    fn import(
        &self,
        path: &Path,
        textures: &crate::texture_plugins::Snapshot<'_>,
        _: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document> {
        standards::scene(path, textures)
    }
}
