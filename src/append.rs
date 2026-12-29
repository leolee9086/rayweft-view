//! 组合已解码的资产。所有可能失败的检查和预览准备均在改动目标 World 之前完成。
use crate::{
    archive::Contents,
    materials::Names,
    mesh_library::{Libraries, MeshRef},
    native::{Label, Palette},
    scene::{Document, Geometry, Node, Primitive},
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Entity, Resource};
use std::{collections::HashMap, sync::Arc};

#[derive(Resource)]
pub(crate) struct MaterialCount(pub usize);

impl Document {
    /// 输入是导入器刚刚交付的文档。保留当前世界的资源、选择、撤销栈和所有旧句柄。
    /// 局部编号只在该来源内有效，网格引用与材质需要同时调整。
    /// 来源的显示状态表并入目标：每个来源状态取新编号，目标当前状态与已有绑定不变。
    pub fn append(&mut self, src: Document) -> Result<HashMap<Entity, Entity>> {
        self.append_inner(src, true)
    }

    /// 剪贴板粘贴：来源的显示表不整表并入（不新增状态），规则由调用方并入目标当前状态。
    pub(crate) fn append_pasted(&mut self, src: Document) -> Result<HashMap<Entity, Entity>> {
        self.append_inner(src, false)
    }

    fn append_inner(
        &mut self,
        mut src: Document,
        keep_display: bool,
    ) -> Result<HashMap<Entity, Entity>> {
        let world = &mut self.world;
        ensure!(
            self.render_asset.is_none() && src.render_asset.is_none(),
            "蒙皮模型暂不支持组合，请用打开新文件"
        );
        // 冻结在来源世界被消耗之前；实体按稍后分配的映射重键。
        let display = crate::display::snapshot(&src.world);
        let base = world
            .get_resource::<MaterialCount>()
            .context("当前模型没有独立材质表")?
            .0;
        let count = src
            .world
            .get_resource::<MaterialCount>()
            .context("新模型没有独立材质表")?
            .0;
        let end = base.checked_add(count).context("材质数量溢出")?;
        u32::try_from(end)?;
        let next = self
            .images
            .keys()
            .max()
            .map_or(Some(0), |i| i.checked_add(1))
            .context("贴图编号溢出")?;
        let image_ids: HashMap<_, _> = src
            .images
            .keys()
            .copied()
            .enumerate()
            .map(|(n, id)| (id, next + n))
            .collect();
        u32::try_from(next + image_ids.len())?;
        let image = |i: usize| image_ids.get(&i).copied().context("新模型引用了缺失的贴图");
        let material = |i: usize| -> Result<usize> {
            ensure!(i < count, "新模型材质越界");
            Ok(base + i)
        };
        let library_base = world.get_resource::<Libraries>().map_or(0, |l| l.0.len());
        let mut libraries = src.world.remove_resource::<Libraries>().unwrap_or_default();
        for lib in &mut libraries.0 {
            let lib = Arc::get_mut(lib).context("请在建立渲染快照之前追加模型")?;
            lib.material_base = material(lib.material_base)?;
        }
        let mut palette = src.world.remove_resource::<Palette>().unwrap_or_default();
        let mut native = Vec::new();
        for (i, mut m) in std::mem::take(Arc::make_mut(&mut palette.0)) {
            m.image = m.image.map(image).transpose()?;
            native.push((material(i)?, m));
        }
        let mut originals = src
            .world
            .remove_resource::<crate::materials::Originals>()
            .unwrap_or_default();
        let originals = std::mem::take(&mut originals.0)
            .into_iter()
            .map(|(id, r)| Ok((material(id)?, r)))
            .collect::<Result<Vec<_>>>()?;
        let mut contents = src.world.remove_resource::<Contents>();
        if let Some(c) = &mut contents {
            for (i, _, _) in &mut c.items {
                *i = material(*i)?;
            }
        }
        let names = src.world.remove_resource::<Names>().unwrap_or_default();
        let mut nodes = Vec::new();
        let mut indices = HashMap::new();
        for (id, n, label, mesh) in src
            .world
            .query::<(Entity, &Node, Option<&Label>, Option<&MeshRef>)>()
            .iter(&src.world)
        {
            let mut mesh = mesh.copied();
            if let Some(m) = &mut mesh {
                ensure!(m.library < libraries.0.len(), "无效的实例网格库");
                m.library += library_base;
            }
            indices.insert(id, nodes.len());
            nodes.push((
                id,
                Node {
                    source_index: n.source_index,
                    local: n.local,
                    global: n.global,
                    parent: n.parent,
                },
                Label(label.map(|l| l.0.clone()).unwrap_or_default()),
                mesh,
            ));
        }
        ensure!(
            nodes
                .iter()
                .all(|(_, n, _, _)| n.parent.is_none_or(|e| indices.contains_key(&e))),
            "追加的模型缺少父节点"
        );
        let mut clips = crate::transforms::clips::records(&mut src.world, &indices)?;
        for b in clips.iter_mut().flat_map(|clip| &mut clip.drawings) {
            if let Some(slot) = b.pattern.material_slot() {
                b.pattern = Arc::new(crate::clipping::section::Pattern::material(material(slot)?));
            }
        }
        let shots = src
            .views()
            .shots()
            .into_iter()
            .map(|shot| {
                shot.lens.clips().check_world(&src.world)?;
                Ok((shot.id, shot.lens.clone()))
            })
            .collect::<Result<Vec<_>>>()?;
        // 先收回源世界持有的所有 Arc，再按唯一网格改写一次。正常导入无需复制顶点数组。
        let mut unique = HashMap::new();
        let mut parts = HashMap::new();
        for (id, ..) in &nodes {
            if let Some(g) = src.world.entity_mut(*id).take::<Geometry>() {
                let key = Arc::as_ptr(&g.0) as *const Primitive;
                unique.entry(key).or_insert(g);
                parts.insert(*id, key);
            }
        }
        for g in unique.values_mut() {
            for p in Arc::make_mut(&mut g.0) {
                p.image = p.image.map(image).transpose()?;
                p.material = Some(material(p.material.context("缺失文档材质编号")?)?);
            }
        }
        // 以下只发布已检查的数据。先分配句柄，父节点不必出现在子节点之前。
        let ids: HashMap<_, _> = indices
            .into_keys()
            .map(|id| (id, world.spawn_empty().id()))
            .collect();
        let mut added = Vec::new();
        if !clips.is_empty() {
            added.extend(nodes.iter().map(|(id, ..)| ids[id]));
        }
        for (id, mut n, label, mesh) in nodes {
            n.parent = n.parent.map(|p| ids[&p]);
            let mut e = world.entity_mut(ids[&id]);
            e.insert((n, label));
            if let Some(k) = parts.get(&id) {
                e.insert(unique[k].clone());
            }
            if let Some(mesh) = mesh {
                e.insert(mesh);
            }
            if let Some(stack) = src
                .world
                .entity_mut(id)
                .take::<crate::transforms::modifiers::Stack>()
            {
                e.insert(stack);
            }
            crate::light_rig::transfer::move_components(&mut src.world, id, world, ids[&id]);
        }
        if let Err(err) = crate::transforms::clips::restore(world, clips, &added) {
            for id in added {
                world.despawn(id);
            }
            return Err(err);
        }
        // 只把来源的书签追加到末尾。当前镜头、开场机位及原有编号均保留。
        if !shots.is_empty() {
            let base = crate::camera::Bookmark::last_order(world);
            for (i, (id, lens)) in shots.into_iter().enumerate() {
                lens.append(world, base + i as u64 + 1, id, &ids);
            }
        }
        world.insert_resource(MaterialCount(end));
        world
            .get_resource_or_init::<crate::materials::Originals>()
            .0
            .extend(originals);
        world
            .get_resource_or_init::<Names>()
            .0
            .extend(names.0.into_iter().map(|(i, n)| (base + i, n)));
        world
            .get_resource_or_init::<Libraries>()
            .0
            .extend(libraries.0);
        if !native.is_empty() {
            Arc::make_mut(&mut world.get_resource_or_init::<Palette>().0).extend(native);
        }
        if let Some(c) = contents {
            if let Some(mut old) = world.get_resource_mut::<Contents>() {
                old.items.extend(c.items);
            } else {
                world.insert_resource(c);
            }
        }
        self.images
            .extend(src.images.into_iter().map(|(id, t)| (image_ids[&id], t)));
        // 机位与节点都已在新世界落位后再重键显示表。目标当前活动状态不在这里改写。
        if keep_display {
            crate::display::merge(world, &display, &ids)?;
        }
        Ok(ids)
    }
}

#[cfg(test)]
#[path = "../tests/unit/append.rs"]
mod tests;
