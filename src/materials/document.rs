//! 文档的材质来源和保存快照。图像沿用导入器的 Arc，不为保存复制像素。
use super::{Book, Layer, Names, recipe};
use crate::{
    archive::{Contents, Export},
    scene::Document,
};
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::prelude::{Resource, World};
use rayweft_material_api::Recipe;
use std::collections::BTreeMap;
use threert_render::{
    live::Coating,
    scene::{self, MAT_DOUBLE_SIDED, MAT_THIN_WALLED},
};

#[derive(Resource, Default)]
pub(crate) struct Originals(pub BTreeMap<usize, Recipe>);
impl Originals {
    pub(crate) fn from_gltf(data: &threert_render::skin::ModelData) -> Result<Self> {
        let mut slots = BTreeMap::new();
        // 默认材质与几何解析器共用尾槽；未用到的库条目不参与导出。
        let default = data.0.materials().len();
        for p in data.0.meshes().flat_map(|m| m.primitives()) {
            let material = p.material();
            let id = material.index().unwrap_or(default);
            let std::collections::btree_map::Entry::Vacant(entry) = slots.entry(id) else {
                continue;
            };
            let mut images = Vec::new();
            let m = scene::gltf_material(
                material.index().map(|_| material),
                &data.2,
                "document",
                &mut |_, _, load| {
                    let slot = i32::try_from(images.len())?;
                    images.push(load()?);
                    Ok(slot)
                },
            )?;
            let maps = [
                m.tex0[0],
                m.tex0[1],
                m.tex0[2],
                m.tex0[3],
                m.tex1[0],
                m.tex1[1],
                m.uv[2] as i32 - 1,
                -1,
            ];
            // 这里的索引只指向本次 CPU 解析收集的图像。负值是无贴图，不是文档编号。
            entry.insert(recipe(&Coating {
                params: m.params,
                base: m.base_color,
                emissive: [m.emissive[0], m.emissive[1], m.emissive[2]],
                layer: m.layer,
                uv: [m.uv[0], m.uv[1], m.uv2[0], m.uv2[1]],
                rotation: 0.,
                cutoff: m.uv2[3],
                thin: m.tex1[2] & MAT_THIN_WALLED != 0,
                double: m.tex1[2] & MAT_DOUBLE_SIDED != 0,
                ao: 1.,
                planar: false,
                maps: maps.map(|slot| images.get(slot as usize).cloned()),
            }));
        }
        Ok(Self(slots))
    }
}

/// 只复制需要在新世界重放的配方。原始 glTF 保持引擎自己的 PBR 和纹理槽。
/// 编辑层已绑定时采用实际启用的修改；尚未绑定的存档才应用显式标定优先规则。
pub(crate) fn freeze(
    world: &World,
    src: Option<&crate::native::Snapshot>,
) -> Result<BTreeMap<usize, Recipe>> {
    let mut recipes = BTreeMap::new();
    let edited = edited(world)?;
    let enabled = edited.map(|(layer, _)| layer.enabled);
    if let Some((layer, book)) = edited.filter(|(layer, _)| layer.enabled) {
        for (entry, row) in layer.entries.iter().zip(&book.rows) {
            if !super::same(&row.current, &row.original) {
                recipes.insert(entry.index(), row.current.clone());
            }
        }
    }
    if let Some(contents) = world
        .get_resource::<Contents>()
        .filter(|c| enabled.unwrap_or(c.enabled))
    {
        for (index, _, recipe) in &contents.items {
            let mut r = recipe.clone();
            if let Some(settings) = src.and_then(|s| s.surfaces.get(index)) {
                r.settings = settings.clone();
            }
            super::validate(&r.settings)?;
            recipes.insert(*index, r);
        }
    }
    Ok(recipes)
}

fn edited(world: &World) -> Result<Option<(&Layer, &Book)>> {
    let Some(book) = world.get_resource::<Book>() else {
        return Ok(None);
    };
    let layer = world
        .get_resource::<Layer>()
        .context("材质编辑记录缺少槽位表")?;
    ensure!(
        layer.entries.len() == book.rows.len(),
        "材质编辑记录与槽位不一致"
    );
    Ok(Some((layer, book)))
}
pub(super) fn edited_contents(world: &World, only: Option<usize>) -> Result<Contents> {
    let (layer, book) = edited(world)?.context("没有可用的材质编辑记录")?;
    let mut items = Vec::new();
    for (i, (e, row)) in layer.entries.iter().zip(&book.rows).enumerate() {
        if only.is_some_and(|n| n != i) {
            continue;
        }
        let r = if only.is_some() || layer.enabled {
            &row.current
        } else {
            &row.original
        };
        items.push((e.index(), e.name.clone(), r.clone()));
    }
    ensure!(only.is_none() || items.len() == 1, "未选择材质");
    Ok(Contents {
        enabled: layer.enabled,
        items,
    })
}

/// 稳定文档槽的有效配方。编辑器尚未启动的无窗任务与实时编辑走相同的解析次序。
pub(crate) fn effective(world: &World, index: usize) -> Result<&Recipe> {
    let edited = edited(world)?;
    if let Some((layer, book)) = edited
        && let Ok(row) = layer
            .entries
            .binary_search_by_key(&index, super::Entry::index)
    {
        let value = &book.rows[row];
        return Ok(if layer.enabled {
            &value.current
        } else {
            &value.original
        });
    }
    if let Some(c) = world.get_resource::<Contents>()
        && edited.map_or(c.enabled, |(l, _)| l.enabled)
        && let Some((_, _, r)) = c.items.iter().find(|(id, _, _)| *id == index)
    {
        return Ok(r);
    }
    world
        .get_resource::<Originals>()
        .and_then(|s| s.0.get(&index))
        .with_context(|| format!("缺少截面材质槽 {index}"))
}

impl Document {
    /// 行号用于交互或外部命令，只有持久的文档编号才能写入绑定和历史。
    pub fn material_slot(&self, row: usize) -> Result<usize> {
        if let Some((layer, _)) = edited(&self.world)? {
            return layer
                .entries
                .get(row)
                .map(super::Entry::index)
                .context("场景材质行号越界");
        }
        self.export_contents(None, None)?
            .items
            .get(row)
            .map(|(id, _, _)| *id)
            .context("场景材质行号越界")
    }
    /// `only` 是材质面板行号；整个模型按稳定的文档编号保存，允许追加和重建尚未结束。
    pub fn export_snapshot(&mut self, only: Option<usize>) -> Result<Export> {
        let contents = self.export_contents(only, None)?;
        Export::capture(&mut self.world, contents, only.is_none())
    }

    /// 与单材质另存共用同一行序。编辑器绑定后按面板而非磁盘槽号查询。
    pub fn material_names(&self) -> Result<Vec<String>> {
        if let Some((layer, _)) = edited(&self.world)? {
            return Ok(layer
                .entries
                .iter()
                .map(|entry| entry.name.clone())
                .collect());
        }
        Ok(self
            .export_contents(None, None)?
            .items
            .into_iter()
            .map(|(_, name, _)| name)
            .collect())
    }

    /// 选区按稳定槽位过滤，不能对过滤后的行号套用材质面板索引。
    pub(crate) fn export_contents(
        &self,
        only: Option<usize>,
        used: Option<&std::collections::HashSet<usize>>,
    ) -> Result<Contents> {
        let needed = |id| used.is_none_or(|set| set.contains(&id));
        let world = &self.world;
        if only.is_some() && world.contains_resource::<Book>() {
            return edited_contents(world, only);
        }
        let mut slots = BTreeMap::new();
        if let Some(source) = world.get_resource::<Originals>() {
            let names = world.get_resource::<Names>();
            for (&id, r) in &source.0 {
                if !needed(id) {
                    continue;
                }
                let label = names
                    .and_then(|n| n.0.get(&id))
                    .filter(|n| !n.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("材质 {}", id + 1));
                slots.insert(id, (label, r.clone()));
            }
        }
        let mut enabled = true;
        // 已提交记录覆盖源槽位；尚未交给编辑器的 USD 配方（包括本次追加）随后合并。
        if let Some((layer, book)) = edited(world)? {
            enabled = layer.enabled;
            for (e, row) in layer.entries.iter().zip(&book.rows) {
                if !needed(e.index()) {
                    continue;
                }
                let r = if enabled { &row.current } else { &row.original };
                slots
                    .entry(e.index())
                    .and_modify(|(_, recipe)| *recipe = r.clone())
                    .or_insert_with(|| (e.name.clone(), r.clone()));
            }
        }
        if let Some(imported) = world.get_resource::<Contents>() {
            if !world.contains_resource::<Book>() {
                enabled = imported.enabled;
            }
            for (id, label, r) in &imported.items {
                if needed(*id) {
                    slots.insert(*id, (label.clone(), r.clone()));
                }
            }
        }
        let items = slots
            .into_iter()
            .enumerate()
            .filter(|(i, _)| only.is_none_or(|n| *i == n))
            .map(|(_, (id, (label, r)))| (id, label, r))
            .collect();
        Ok(Contents { enabled, items })
    }
}
