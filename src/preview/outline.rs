//! 仅将场景实体、局部包围盒和预览批次交给插件。图层算法和 GPU 生命周期在插件内。
use super::{Batch, Mesh, Preview};
use crate::{
    camera::Orbit,
    hierarchy::{Forest, Trees},
};
use bevy_ecs::{entity::Entity, world::World};
use rayweft_render_device_api::Pipelines;
use std::collections::HashSet;
use wgpu as w;

use crate::scene::{Geometry, Node, bounds::Bounds};
use bevy_ecs::prelude::Mut;
use rayweft_outline::{Box3, Footprint, Layer};
pub use rayweft_outline::{Ink, Style};
mod scope;
pub use scope::{FrameScene, Scope, ScopeStyle};
/// 选择与范围共用批次分区：遍历较小的一侧，逐网格消费槽号而不复制几何。
fn partitions<'a>(
    meshes: &'a [Mesh],
    members: &'a HashSet<Entity>,
) -> impl Iterator<Item = (&'a [Batch], Vec<u32>)> {
    meshes.iter().map(move |mesh| {
        let slots = if mesh.slots.len() < members.len() {
            mesh.slots
                .iter()
                .filter(|(id, _)| members.contains(id))
                .map(|(_, s)| s.0 as u32)
                .collect()
        } else {
            members
                .iter()
                .filter_map(|id| mesh.slots.get(id).map(|s| s.0 as u32))
                .collect()
        };
        (mesh.batches.as_slice(), slots)
    })
}

pub fn descendants(tree: &Forest, roots: &[Entity]) -> HashSet<Entity> {
    let mut todo = roots.to_vec();
    let mut visited = HashSet::new();
    let mut selected = HashSet::new();
    while let Some(id) = todo.pop() {
        if visited.insert(id)
            && let Some(node) = tree.nodes.get(&id)
        {
            if node.mesh {
                selected.insert(id);
            }
            todo.extend_from_slice(&node.children);
        }
    }
    selected
}

/// 隐藏只影响显示：树成员和选集不变，描边、范围框只按可见实例计算。
pub(super) fn visible(world: &World, ids: HashSet<Entity>) -> HashSet<Entity> {
    match world.get_resource::<crate::clipping::Visibility>() {
        Some(visibility) => ids
            .into_iter()
            .filter(|&id| !visibility.hidden(id))
            .collect(),
        None => ids,
    }
}

#[derive(Default)]
pub struct Outline {
    roots: Vec<Entity>,
    instances: Option<std::sync::Arc<HashSet<Entity>>>,
    revision: Option<(u64, u64)>,
    selection_revision: Option<u64>,
    /// 上次重建时的可见性快照（内部全是 Arc）。共享快照指针相同即未变，
    /// 本帧同步即可发现隐藏集变化，无需等下一帧或逐帧深比较隐藏集。
    mask: Option<crate::clipping::Visibility>,
    selected: HashSet<Entity>,
    footprint: Footprint,
    layer: Layer,
}

impl Outline {
    pub fn new(layer: Layer) -> Self {
        Self {
            layer,
            ..Default::default()
        }
    }
    pub fn bytes(&self) -> u64 {
        self.layer.bytes()
    }
    pub fn release(&mut self) {
        self.layer.release();
    }
    /// 新批次即便只包含遮挡者也会改变可见性。文档实体编号可在另一文档重用。
    pub fn reset(&mut self) {
        self.revision = None;
        self.selection_revision = None;
        self.mask = None;
        self.instances = None;
        self.layer.release();
        self.selected.clear();
        self.footprint.invalidate();
        self.layer.changed();
    }
    pub fn textures_changed(&mut self) {
        self.layer.changed();
    }
    /// 几何可见性变化不改变选区、源几何和保守工作窗。
    pub fn visibility_changed(&mut self, affected: super::Affected) {
        match affected {
            super::Affected::All => self.layer.changed(),
            super::Affected::Instance(id) => self.layer.moved(self.selected.contains(&id)),
        }
    }
    pub fn moved(&mut self, id: Entity) {
        let selected = self.selected.contains(&id);
        self.layer.moved(selected);
        if selected {
            self.footprint.invalidate();
        }
    }
    /// 描边工作窗只服务于剔除。超过实例上限或缺少任一盒时退回全屏。
    fn refresh(&mut self, world: &mut World) {
        self.footprint.refresh(self.selected.len(), |boxes| {
            world.init_resource::<Bounds>();
            world.resource_scope(|w, mut cache: Mut<Bounds>| {
                for &id in &self.selected {
                    let Some(node) = w.get::<Node>(id) else {
                        return;
                    };
                    let Some(bounds) = w.get::<Geometry>(id).and_then(|g| cache.get(g)) else {
                        return;
                    };
                    boxes.push((
                        Box3 {
                            min: bounds.min,
                            max: bounds.max,
                        },
                        node.global,
                    ));
                }
            });
        });
    }
    /// 常规视口直接取文档选集。不依赖属性面板，也不逐帧遍历选集或解析显示用字符串。
    pub fn sync_document(
        &mut self,
        document: u64,
        trees: &Trees,
        world: &mut World,
        meshes: &[Mesh],
    ) {
        let stamp = (document, trees.revision(world));
        let selected = trees.selection_revision(world);
        let mask = world.get_resource::<crate::clipping::Visibility>().cloned();
        let mask_changed = super::visibility::mask_changed(self.mask.as_ref(), mask.as_ref());
        if !mask_changed
            && self.revision == Some(stamp)
            && self.selection_revision == Some(selected)
        {
            self.mask = mask;
            self.refresh(world);
            return;
        }
        self.selection_revision = Some(selected);
        self.instances = None;
        self.roots.clear();
        self.roots.extend(trees.members(world));
        self.mask = mask;
        self.rebuild_roots(stamp, trees, world, meshes);
    }

    /// 非文档的显式目标（例如独立预览）仍支持外部提供根迭代器。
    pub fn sync(
        &mut self,
        document: u64,
        trees: &Trees,
        world: &mut World,
        roots: impl Iterator<Item = Entity>,
        meshes: &[Mesh],
    ) {
        self.selection_revision = None;
        let stamp = (document, trees.revision(world));
        // 不在每次光追累积时复制选区、展开层级或扫描批次。
        let mut n = 0;
        let mask = world.get_resource::<crate::clipping::Visibility>().cloned();
        let mut change = self.instances.take().is_some()
            || self.revision != Some(stamp)
            || super::visibility::mask_changed(self.mask.as_ref(), mask.as_ref());
        self.mask = mask;
        for id in roots {
            if self.roots.get(n) != Some(&id) {
                self.roots.truncate(n);
                self.roots.push(id);
                change = true;
            }
            n += 1;
        }
        if !change && n == self.roots.len() {
            self.refresh(world);
            return;
        }
        self.roots.truncate(n);
        self.rebuild_roots(stamp, trees, world, meshes);
    }

    fn rebuild_roots(
        &mut self,
        stamp: (u64, u64),
        trees: &Trees,
        world: &mut World,
        meshes: &[Mesh],
    ) {
        self.revision = Some(stamp);
        let ids = descendants(trees.get(world), &self.roots);
        self.selected = if self.roots.is_empty() {
            HashSet::new()
        } else {
            visible(world, ids)
        };
        self.rebuild(world, meshes);
    }
    /// 裁剪过滤已经是提交时展开过的实例名单。网格本身也能有孩子，不能再递归一次。
    /// 同一份不可变快照在静止累积和仅换提示色时复用已有批次。
    pub fn sync_instances(
        &mut self,
        document: u64,
        trees: &Trees,
        world: &mut World,
        ids: &std::sync::Arc<HashSet<Entity>>,
        meshes: &[Mesh],
    ) {
        self.selection_revision = None;
        let stamp = (document, trees.revision(world));
        let mask = world.get_resource::<crate::clipping::Visibility>().cloned();
        let mask_changed = super::visibility::mask_changed(self.mask.as_ref(), mask.as_ref());
        if !mask_changed
            && self.revision == Some(stamp)
            && self
                .instances
                .as_ref()
                .is_some_and(|old| std::sync::Arc::ptr_eq(old, ids))
        {
            self.mask = mask;
            self.refresh(world);
            return;
        }
        let selected = match &mask {
            Some(visibility) => (**ids)
                .iter()
                .copied()
                .filter(|&id| !visibility.hidden(id))
                .collect(),
            None => (**ids).clone(),
        };
        self.mask = mask;
        self.roots.clear();
        self.instances = Some(ids.clone());
        if self.revision == Some(stamp) && self.selected == selected {
            self.refresh(world);
            return;
        }
        self.revision = Some(stamp);
        self.selected = selected;
        self.rebuild(world, meshes);
    }
    fn rebuild(&mut self, world: &mut World, meshes: &[Mesh]) {
        self.footprint.invalidate();
        self.refresh(world);
        if self.selected.is_empty() {
            self.layer.replace(std::iter::empty());
            return;
        }
        self.layer.replace(partitions(meshes, &self.selected));
    }
    pub fn active(&self, style: Style) -> bool {
        self.layer.active(style)
    }
    pub fn draw(&mut self, scene: Scene, encoder: &mut w::CommandEncoder, color: &w::TextureView) {
        let aspect = scene.size[0] as f32 / scene.size[1] as f32;
        let raster = Raster(scene.preview, scene.meshes);
        self.layer.draw(
            rayweft_outline::Scene {
                pipelines: scene.pipelines,
                queue: scene.queue,
                raster: &raster,
                format: scene.format,
                size: scene.size,
                style: scene.style,
                camera: rayweft_outline::Camera {
                    projection: scene.camera.projection(aspect),
                    view: scene.camera.world_matrix().inverse(),
                },
            },
            &self.footprint,
            encoder,
            color,
        );
    }
}
struct Raster<'a>(&'a Preview, &'a [Mesh]);
impl rayweft_outline::Raster for Raster<'_> {
    fn draw_batches(&self, pass: &mut w::RenderPass, index: usize, batches: &[Batch]) {
        self.0.draw_batches(pass, &self.1[index], batches);
    }
}

pub struct Scene<'a> {
    pub pipelines: &'a Pipelines,
    pub queue: &'a w::Queue,
    pub preview: &'a Preview,
    pub meshes: &'a [Mesh],
    pub format: w::TextureFormat,
    pub size: [u32; 2],
    pub camera: Orbit,
    pub style: Style,
}

#[cfg(test)]
#[path = "../../tests/unit/selection_outline.rs"]
mod tests;
