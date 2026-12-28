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

/// 普通选区超过上限由图层做全屏解析。范围框则合并为一个世界包围盒，
/// 不分配与实例数成正比的临时数组；任一成员缺失时不画残缺的边框。
fn refresh_footprint(
    footprint: &mut Footprint,
    world: &mut World,
    ids: &HashSet<Entity>,
    merge: bool,
) {
    footprint.refresh(if merge { 1 } else { ids.len() }, |boxes| {
        world.init_resource::<Bounds>();
        world.resource_scope(|w, mut cache: Mut<Bounds>| {
            let mut min = glam::Vec3::splat(f32::INFINITY);
            let mut max = -min;
            for &id in ids {
                let Some(node) = w.get::<Node>(id) else {
                    return;
                };
                let Some(bounds) = w.get::<Geometry>(id).and_then(|g| cache.get(g)) else {
                    return;
                };
                if merge {
                    let placed = bounds.transformed(node.global);
                    min = min.min(placed.min);
                    max = max.max(placed.max);
                } else {
                    boxes.push((
                        Box3 {
                            min: bounds.min,
                            max: bounds.max,
                        },
                        node.global,
                    ));
                }
            }
            if merge {
                boxes.push((Box3 { min, max }, glam::Mat4::IDENTITY));
            }
        });
    });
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

#[derive(Default)]
pub struct Outline {
    roots: Vec<Entity>,
    instances: Option<std::sync::Arc<HashSet<Entity>>>,
    revision: Option<(u64, u64)>,
    selection_revision: Option<u64>,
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
    fn refresh(&mut self, world: &mut World) {
        refresh_footprint(&mut self.footprint, world, &self.selected, false);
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
        if self.revision == Some(stamp) && self.selection_revision == Some(selected) {
            self.refresh(world);
            return;
        }
        self.selection_revision = Some(selected);
        self.instances = None;
        self.roots.clear();
        self.roots.extend(trees.members(world));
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
        let mut change = self.instances.take().is_some() || self.revision != Some(stamp);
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
        self.selected = if self.roots.is_empty() {
            HashSet::new()
        } else {
            descendants(trees.get(world), &self.roots)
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
        if self.revision == Some(stamp)
            && self
                .instances
                .as_ref()
                .is_some_and(|old| std::sync::Arc::ptr_eq(old, ids))
        {
            self.refresh(world);
            return;
        }
        self.roots.clear();
        self.instances = Some(ids.clone());
        if self.revision == Some(stamp) && self.selected == **ids {
            self.refresh(world);
            return;
        }
        self.revision = Some(stamp);
        self.selected.clone_from(ids);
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
