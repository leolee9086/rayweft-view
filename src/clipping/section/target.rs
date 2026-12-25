//! 拖入期间只冻结实体句柄、世界矩阵和共享网格。一个工作线程独占一份缓存，
//! 悬停只求穿过的正向框面；切面与镜头无关，光标移动无需重复切同一张网格。
use super::{
    Document, Face, Frame, Geometry, Node, Pattern, Point, Region, RegionId, Section, Visibility,
};
use crate::{camera::Orbit, picking::Picking, scene::bounds::Bounds, transforms::Transforms};
use anyhow::{Context, Result, ensure};
use bevy_ecs::{entity::Entity, world::WorldId};
use glam::Mat4;
use std::{collections::HashMap, sync::Arc};

#[path = "pat_scale.rs"]
mod scale;
pub use scale::{CheckedPat, PatEdit, PatReview};

struct Row {
    entity: Entity,
    global: Mat4,
    mesh: Geometry,
}

pub struct DropScene {
    world: WorldId,
    scope: Visibility,
    rows: Vec<Row>,
    frames: Vec<Frame>,
    cuts: HashMap<usize, Arc<Section>>,
    bounds: Bounds,
}

pub struct Target {
    section: Arc<Section>,
    id: RegionId,
    at: Point,
}

impl Document {
    pub fn drop_scene(&mut self) -> Result<DropScene> {
        ensure!(
            self.render_asset.is_none(),
            "整模骨骼资产没有可用的逐实例变形截面"
        );
        ensure!(Transforms.editing_idle(&self.world), "请先结束拖动");
        let scope = self
            .shot_visibility(None)?
            .filter(|v| !v.is_empty())
            .context("请先启用独立裁剪框")?;
        let mut frames = Vec::new();
        for (volume, placed) in scope.boxes().iter().enumerate() {
            ensure!(scope.owner(volume).is_some(), "请选择文档中的独立裁剪框");
            let (lo, hi) = placed.shape.bounds();
            for (upper, bounds) in [(false, lo), (true, hi)] {
                for (axis, bound) in bounds.iter().enumerate() {
                    if bound.is_some() {
                        frames.push(Frame::new(
                            &scope,
                            Face {
                                volume,
                                axis,
                                upper,
                            },
                        )?);
                    }
                }
            }
        }
        ensure!(!frames.is_empty(), "裁剪框尚未设置切面");
        let rows = self
            .world
            .query::<(Entity, &Node, &Geometry)>()
            .iter(&self.world)
            .map(|(entity, node, mesh)| Row {
                entity,
                global: node.global,
                mesh: mesh.clone(),
            })
            .collect();
        Ok(DropScene {
            world: self.world.id(),
            scope,
            rows,
            frames,
            cuts: HashMap::new(),
            bounds: Bounds::default(),
        })
    }
}

impl DropScene {
    /// 只核对影响截面或遮挡的输入。镜头和图案另行读取，标签、材质不使切面失效。
    pub fn current(&self, doc: &mut Document) -> bool {
        if doc.world.id() != self.world
            || doc.render_asset.is_some()
            || !doc
                .world
                .get_resource::<Visibility>()
                .is_some_and(|v| v.same_snapshot(&self.scope))
        {
            return false;
        }
        let mut query = doc.world.query::<(Entity, &Node, &Geometry)>();
        let mut rows = query.iter(&doc.world);
        self.rows.iter().all(|old| {
            rows.next().is_some_and(|(id, n, g)| {
                old.entity == id && n.global == old.global && Arc::ptr_eq(&g.0, &old.mesh.0)
            })
        }) && rows.next().is_none()
    }

    fn cut(&mut self, index: usize) -> Result<&Arc<Section>> {
        if let std::collections::hash_map::Entry::Vacant(slot) = self.cuts.entry(index) {
            let rows = self
                .rows
                .iter()
                .map(|r| (r.entity, r.global, &r.mesh, None));
            let section = Section::cut(&self.scope, self.frames[index], rows)?;
            slot.insert(Arc::new(section));
        }
        Ok(&self.cuts[&index])
    }

    /// 以当前取景和真实物理像素求最近的可见实区。先判平面距离，再查精确剖切，
    /// 不用开壳后的背墙或鼠标下第一个网格实例替代截面。
    pub fn pick(&mut self, camera: Orbit, size: [u32; 2], pixel: [f32; 2]) -> Result<Target> {
        let dir = Picking::direction(camera, size, pixel)?
            .try_normalize()
            .context("无效视线")?;
        let near = camera.ray_min(dir).context("视线不在取景范围内")?;
        let mut hits: Vec<_> = self
            .frames
            .iter()
            .enumerate()
            .filter_map(|(i, frame)| {
                let (t, at) = frame.intersect(camera.eye().as_dvec3(), dir.as_dvec3())?;
                (t >= f64::from(near)).then_some((t, i, at))
            })
            .collect();
        hits.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut best = None;
        for (t, index, at) in hits {
            if let Some((depth, _)) = &best
                && t > *depth
            {
                break;
            }
            let cut = self.cut(index)?;
            let Some(id) = cut.try_region(at)? else {
                continue;
            };
            ensure!(best.is_none(), "选点命中重合框面，请先切换裁剪框");
            best = Some((
                t,
                Target {
                    section: cut.clone(),
                    id,
                    at,
                },
            ));
        }
        let (distance, target) = best.context("请选中朝向镜头的封闭截面，避开孔洞和开放线")?;
        let rows = self.rows.iter().map(|r| (r.entity, r.global, &r.mesh));
        let front = Picking::nearest(
            rows,
            &mut self.bounds,
            Some(&self.scope),
            camera.eye(),
            dir,
            near,
            distance as f32,
        );
        ensure!(front.is_none(), "该处截面被前景遮挡");
        Ok(target)
    }
}

impl Target {
    pub fn frame(&self) -> Frame {
        self.section.frame
    }
    pub fn at(&self) -> Point {
        self.at
    }
    pub fn region(&self) -> &Region {
        let i = self
            .section
            .instances
            .binary_search_by_key(&self.id.entity, |p| p.entity)
            .unwrap();
        &self.section.instances[i].regions[self.id.index]
    }

    pub fn same_region(&self, other: &Self) -> bool {
        self.id == other.id && Arc::ptr_eq(&self.section, &other.section)
    }

    /// 只有仍属于这次只读求值的结果才可用。图案历史可能在后台计算期间已改变，
    /// 所以不复用旧的填充表，也不重新按槽号找一个恰好在同一位置的物体。
    pub fn apply(
        self,
        scene: DropScene,
        doc: &mut Document,
        pattern: Option<Arc<Pattern>>,
    ) -> Result<bool> {
        let at = self.at;
        let cut = self.into_cut(scene, doc)?;
        Ok(doc.edit_cut(&cut, at, pattern, |_, _| Ok(()))?.is_some())
    }

    pub fn apply_face(self, scene: DropScene, doc: &mut Document, slot: usize) -> Result<bool> {
        let cut = self.into_cut(scene, doc)?;
        Ok(doc.paint_cut(&cut, slot, |_, _| Ok(()))?.is_some())
    }

    fn into_cut(self, mut scene: DropScene, doc: &mut Document) -> Result<Section> {
        self.take_cut(&mut scene, doc)
    }

    fn take_cut(self, scene: &mut DropScene, doc: &mut Document) -> Result<Section> {
        ensure!(Transforms.editing_idle(&doc.world), "请先结束拖动");
        ensure!(
            scene.current(doc)
                && scene
                    .cuts
                    .values()
                    .any(|cut| Arc::ptr_eq(cut, &self.section)),
            "剖面已变化，请重新选取"
        );
        scene.cuts.clear();
        let mut cut = Arc::unwrap_or_clone(self.section);
        cut.resolve(&doc.world);
        Ok(cut)
    }
}
