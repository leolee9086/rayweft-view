//! 编辑器选择线。层级变化时拆分原有实例区间，视图变化时渲染可见面；
//! 静止帧只混合一张覆盖率图。既不遍历三角形，也不要求模型拓扑封闭。
mod gpu;
mod region;

use super::{Batch, Mesh, Preview};
use crate::{
    camera::Orbit,
    hierarchy::{Forest, Trees},
};
use bevy_ecs::{entity::Entity, world::World};
use rayweft_render_device_api::Pipelines;
use std::collections::HashSet;
use wgpu as w;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// 线宽为完整的物理像素宽度，与相机及工作画幅无关。
    pub contour: f32,
    pub crease: f32,
    pub contour_opacity: f32,
    pub crease_opacity: f32,
    pub angle: f32,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            contour: 2.1,
            crease: 1.25,
            contour_opacity: 1.,
            crease_opacity: 0.88,
            angle: 35.,
        }
    }
}

#[derive(Default)]
struct Partition {
    front: Vec<Batch>,
    rest: Vec<Batch>,
}
impl Partition {
    // 对重复实例仅在选中状态改变处截断 draw；一个槽可被多个材质批次引用。
    fn new(batches: &[Batch], mut selected: Vec<u32>) -> Self {
        selected.sort_unstable();
        let mut out = Self::default();
        for batch in batches {
            let mut start = batch.instances.start;
            let end = batch.instances.end;
            let i = selected.partition_point(|&v| v < start);
            let j = selected.partition_point(|&v| v < end);
            for run in selected[i..j].chunk_by(|a, b| *a + 1 == *b) {
                if start < run[0] {
                    out.rest.push(Batch {
                        instances: start..run[0],
                        ..batch.clone()
                    });
                }
                start = run.last().unwrap() + 1;
                out.front.push(Batch {
                    instances: run[0]..start,
                    ..batch.clone()
                });
            }
            if start < end {
                out.rest.push(Batch {
                    instances: start..end,
                    ..batch.clone()
                });
            }
        }
        out
    }
}

fn descendants(tree: &Forest, roots: &[Entity]) -> HashSet<Entity> {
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
    revision: Option<(u64, u64)>,
    selected: HashSet<Entity>,
    footprint: region::Footprint,
    parts: Vec<Partition>,
    gpu: Option<gpu::Renderer>,
    camera: Option<Orbit>,
    dirty: Dirty,
}
#[derive(Default, Debug, PartialEq)]
struct Dirty {
    front: bool,
    rest: bool,
}
impl Dirty {
    const BOTH: Self = Self {
        front: true,
        rest: true,
    };
}

impl Outline {
    /// 新批次即便只包含遮挡者也会改变可见性。文档实体编号可在另一文档重用。
    pub fn reset(&mut self) {
        self.revision = None;
        self.parts.clear();
        self.selected.clear();
        self.footprint.invalidate();
        self.dirty = Dirty::BOTH;
    }
    pub fn textures_changed(&mut self) {
        self.dirty = Dirty::BOTH;
    }
    pub fn moved(&mut self, id: Entity) {
        if self.selected.contains(&id) {
            self.dirty.front = true;
            self.footprint.invalidate();
        } else {
            self.dirty.rest = true;
        }
    }
    pub fn sync(
        &mut self,
        document: u64,
        trees: &Trees,
        world: &mut World,
        roots: impl Iterator<Item = Entity>,
        meshes: &[Mesh],
    ) {
        let stamp = (document, trees.revision(world));
        // 不在每次光追累积时复制选区、展开层级或扫描批次。
        let mut n = 0;
        let mut change = self.revision != Some(stamp);
        for id in roots {
            if self.roots.get(n) != Some(&id) {
                self.roots.truncate(n);
                self.roots.push(id);
                change = true;
            }
            n += 1;
        }
        if !change && n == self.roots.len() {
            self.footprint.refresh(world, &self.selected);
            return;
        }
        self.roots.truncate(n);
        self.revision = Some(stamp);
        self.selected = if self.roots.is_empty() {
            HashSet::new()
        } else {
            descendants(trees.get(world), &self.roots)
        };
        self.footprint.invalidate();
        self.footprint.refresh(world, &self.selected);
        self.parts.clear();
        self.dirty = Dirty::BOTH;
        if self.selected.is_empty() {
            if let Some(g) = &mut self.gpu {
                g.release();
            }
            return;
        }
        for mesh in meshes {
            let slots = if mesh.slots.len() < self.selected.len() {
                mesh.slots
                    .iter()
                    .filter(|(id, _)| self.selected.contains(id))
                    .map(|(_, s)| s.0 as u32)
                    .collect()
            } else {
                self.selected
                    .iter()
                    .filter_map(|id| mesh.slots.get(id).map(|s| s.0 as u32))
                    .collect()
            };
            self.parts.push(Partition::new(&mesh.batches, slots));
        }
    }
    pub fn active(&self, style: Style) -> bool {
        !self.parts.is_empty()
            && ((style.contour > 0. && style.contour_opacity > 0.)
                || (style.crease > 0. && style.crease_opacity > 0.))
    }
    pub fn draw(&mut self, scene: Scene, encoder: &mut w::CommandEncoder, color: &w::TextureView) {
        if !self.active(scene.style) {
            return;
        }
        let gpu = self.gpu.get_or_insert_with(|| {
            gpu::Renderer::new(scene.pipelines, scene.preview, scene.format)
        });
        if self.camera != Some(scene.camera) {
            self.dirty = Dirty::BOTH;
        }
        gpu.encode(
            &scene,
            &self.parts,
            &self.footprint,
            encoder,
            color,
            std::mem::take(&mut self.dirty),
        );
        self.camera = Some(scene.camera);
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
