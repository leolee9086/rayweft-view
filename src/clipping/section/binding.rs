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
use bevy_ecs::world::World;
use glam::DVec2;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) struct Resolved {
    index: usize,
    pub pattern: Arc<Pattern>,
    pub at: Point,
    pub offset: DVec2,
    pub conflict: bool,
}

impl Section {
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
        let face = self.frame.face;
        for (index, b) in drawings::bindings(world, owner).iter().enumerate() {
            if b.axis != face.axis || b.upper != face.upper {
                continue;
            }
            let Some(node) = world.get::<Node>(b.host) else {
                continue;
            };
            let at = self.frame.projector(node.global)(b.local);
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

impl Document {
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
        let face = section.frame.face;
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
            let part = &section.instances[section
                .instances
                .binary_search_by_key(&id.entity, |p| p.entity)
                .unwrap()];
            // 当前区域先单独确认有落笔，再加上同面其余图案，防止组合后无法出图。
            let mut plot = Plot::default();
            if let Some(existing) = current {
                plot.offset = existing.offset;
                next[existing.index].pattern = pattern.clone();
            } else {
                let world = w.get::<Node>(id.entity).unwrap().global;
                let local = section.frame.instance_point(world, at)?;
                let projected = section.frame.projector(world)(local);
                ensure!(
                    part.pick(projected)? == Some(id),
                    "锚点无法稳定定位，请另选区域内部的点"
                );
                plot.offset = DVec2::from(projected) - DVec2::from(at);
                next.push(Binding {
                    host: id.entity,
                    axis: face.axis,
                    upper: face.upper,
                    local,
                    at,
                    pattern: pattern.clone(),
                });
            }
            plot.draw(&part.regions[id.index], &pattern, |_| Ok(()))?;
            ensure!(
                plot.strokes + plot.dots + plot.images > 0,
                "图案未落入实区，请调整间距或原点"
            );
            section.check_remaining(id, &mut plot)?;
        } else {
            next.remove(current.context("选中区域没有已放置的图案")?.index);
        }
        drawings::commit(w, owner, next, sync)
    }
}
