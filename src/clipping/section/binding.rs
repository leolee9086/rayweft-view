//! 持久化的是框、局部面、几何实例与投点。区域只在这份截面上有效。
use super::{Document, Node, Pattern, Point, RegionId, Section, plot::Plot};
use crate::{
    clipping::slice::Face,
    transforms::{
        SceneChange, Transforms,
        drawings::{self, Binding},
    },
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::{entity::Entity, world::World};
use glam::{DVec2, Mat4};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) struct Resolved {
    pub(super) index: usize,
    pub pattern: Arc<Pattern>,
    pub at: Point,
    pub offset: DVec2,
    pub conflict: bool,
}

#[derive(Debug)]
pub(super) struct NoInk;
impl std::fmt::Display for NoInk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("图案未落入实区，请调整间距或原点")
    }
}
impl std::error::Error for NoInk {}

impl Section {
    /// 同一实例的实区才共享锚点。整面涂刷直接针对已切好的各实例，允许投影重合。
    pub(super) fn place(
        &self,
        world: &World,
        part: &super::Instance,
        index: usize,
        at: Option<Point>,
        pattern: &Arc<Pattern>,
        next: &mut Vec<Binding<bevy_ecs::entity::Entity>>,
    ) -> Result<DVec2> {
        let id = RegionId {
            entity: part.entity,
            index,
        };
        if let Some(existing) = self.fills.get(&id) {
            ensure!(
                !existing.conflict,
                "多个锚点落入同一区域，请先分开截面再编辑"
            );
            next[existing.index].pattern = pattern.clone();
            return Ok(existing.offset);
        }
        // 外环中心可能落在孔内。取最大实三角形重心，避开狭带边缘。
        let at = match at {
            Some(at) => at,
            None => interior(&part.regions[index])?,
        };
        let matrix = world
            .get::<Node>(part.entity)
            .context("截面宿主已移除")?
            .global;
        let local = self.frame.instance_point(matrix, at)?;
        let projected = self.frame.projector(matrix)(local);
        ensure!(
            part.pick(projected)? == Some(id),
            "锚点无法稳定定位，请另选区域内部的点"
        );
        let face = self.frame.face;
        next.push(Binding {
            host: part.entity,
            axis: face.axis,
            upper: face.upper,
            local,
            at,
            pattern: pattern.clone(),
        });
        Ok(DVec2::from(projected) - DVec2::from(at))
    }

    pub(super) fn check_fill(&self, id: RegionId, pattern: &Pattern, offset: DVec2) -> Result<()> {
        let mut plot = Plot::default();
        plot.offset = offset;
        let part = &self.instances[self
            .instances
            .binary_search_by_key(&id.entity, |p| p.entity)
            .unwrap()];
        plot.draw(&part.regions[id.index], pattern, |_| Ok(()))?;
        ensure!(plot.strokes + plot.dots + plot.surfaces > 0, NoInk);
        self.check_remaining(id, &mut plot)
    }

    fn check_remaining(&self, changed: RegionId, plot: &mut Plot) -> Result<()> {
        for (key, fill) in &self.fills {
            if key == &changed || fill.conflict {
                continue;
            }
            let i = self
                .instances
                .binary_search_by_key(&key.entity, |part| part.entity)
                .unwrap();
            plot.offset = fill.offset;
            plot.draw(&self.instances[i].regions[key.index], &fill.pattern, |_| {
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(super) fn resolve(&mut self, world: &World) {
        let Some(owner) = self.owner else { return };
        self.resolve_bindings(drawings::bindings(world, owner), |host| {
            world.get::<Node>(host).map(|node| node.global)
        });
    }

    // 文档编辑读取当前姿态；摄影使用点击时的姿态。命中、休眠和冲突规则只保留一份。
    pub(super) fn resolve_bindings(
        &mut self,
        bindings: &[Binding<Entity>],
        matrix: impl Fn(Entity) -> Option<Mat4>,
    ) {
        let face = self.frame.face;
        for (index, b) in bindings.iter().enumerate() {
            if b.axis != face.axis || b.upper != face.upper {
                continue;
            }
            let Some(global) = matrix(b.host) else {
                continue;
            };
            let at = self.frame.projector(global)(b.local);
            // 区域丢失、锚点变成孔或落在边上都保留原记录。不找最近区域，不猜测。
            let Some(id) = self
                .instances
                .binary_search_by_key(&b.host, |part| part.entity)
                .ok()
                .and_then(|i| self.instances[i].pick(at).ok().flatten())
            else {
                self.dormant += 1;
                continue;
            };
            // 同一实例的两个分区后来合并时，不以记录先后决定胜者。
            self.fills
                .entry(id)
                .and_modify(|r| {
                    self.dormant += if r.conflict { 1 } else { 2 };
                    r.conflict = true;
                })
                .or_insert_with(|| Resolved {
                    index,
                    at,
                    pattern: b.pattern.clone(),
                    conflict: false,
                    offset: DVec2::from(at) - DVec2::from(b.at),
                });
        }
    }
}

fn interior(rings: &super::Region) -> Result<Point> {
    let (points, indices) = super::caps::triangulate(rings)?;
    let (_, center) = indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|tri| {
            let [a, b, c] = tri.map(|i| DVec2::from(points[i as usize]));
            ((b - a).perp_dot(c - a).abs(), (a + b + c) / 3.)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .context("截面没有可用的实区")?;
    Ok(center.to_array())
}

impl Document {
    /// 此刻该框面上所有封闭实区一次提交。开放边、孔、休眠绑定和其他框面保持原样。
    pub fn paint_section_face<T>(
        &mut self,
        shot: Option<usize>,
        face: Face,
        slot: usize,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<Option<T>> {
        ensure!(Transforms.editing_idle(&self.world), "请先结束拖动");
        let cut = self.section(shot, face)?;
        self.paint_cut(&cut, slot, sync)
    }

    pub(super) fn paint_cut<T>(
        &mut self,
        cut: &Section,
        slot: usize,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<Option<T>> {
        let owner = cut.owner.context("请选择文档中的独立裁剪框")?;
        crate::materials::effective(&self.world, slot)?;
        let pattern = Arc::new(Pattern::material(slot));
        let mut next = drawings::bindings(&self.world, owner).to_vec();
        ensure!(
            cut.instances.iter().any(|p| !p.regions.is_empty()),
            "该框面没有封闭实区"
        );
        for part in &cut.instances {
            for i in 0..part.regions.len() {
                cut.place(&self.world, part, i, None, &pattern, &mut next)?;
            }
        }
        drawings::commit(&mut self.world, owner, next, sync)
    }
    /// 同一个命令供交互与离线文档使用。提交时从当前世界重新命中，不接受过期区域号。
    /// None 清除，Some 放置或替换；替换时保留锚点，不用第二次点击位置重置相位。
    pub fn edit_section<T>(
        &mut self,
        shot: Option<usize>,
        face: Face,
        at: Point,
        pattern: Option<Arc<Pattern>>,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<Option<T>> {
        ensure!(Transforms.editing_idle(&self.world), "请先结束拖动");
        let section = self.section(shot, face)?;
        self.edit_cut(&section, at, pattern, sync)
    }

    pub(super) fn edit_cut<T>(
        &mut self,
        section: &Section,
        at: Point,
        pattern: Option<Arc<Pattern>>,
        sync: impl FnOnce(&mut World, SceneChange) -> Result<T>,
    ) -> Result<Option<T>> {
        let owner = section.owner.context("请选择文档中的独立裁剪框")?;
        let id = section.region_at(at)?;
        let current = section.fills.get(&id);
        ensure!(
            !current.is_some_and(|r| r.conflict),
            "多个锚点落入同一区域，请先分开截面再编辑"
        );
        let w = &mut self.world;
        let mut next = drawings::bindings(w, owner).to_vec();
        if let Some(pattern) = pattern {
            if let Some(slot) = pattern.material_slot() {
                crate::materials::effective(w, slot)?;
            }
            let part = &section.instances[section
                .instances
                .binary_search_by_key(&id.entity, |p| p.entity)
                .unwrap()];
            // 当前区域先单独确认有落笔，再加上同面其余图案，防止组合后无法出图。
            let offset = section.place(w, part, id.index, Some(at), &pattern, &mut next)?;
            section.check_fill(id, &pattern, offset)?;
        } else {
            next.remove(current.context("选中区域没有已放置的图案")?.index);
        }
        drawings::commit(w, owner, next, sync)
    }
}
