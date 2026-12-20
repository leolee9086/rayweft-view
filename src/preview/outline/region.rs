//! 小选区只启动覆盖它的工作组。深度图、采样网格和相机仍使用完整视口坐标。
use crate::scene::{
    Geometry, Node,
    bounds::{Bounds, Box3},
};
use bevy_ecs::prelude::{Entity, Mut, World};
use glam::{Mat4, UVec2, Vec2, Vec4};
use std::collections::HashSet;

// 给 CPU 端的包围盒更新设置上限，避免密集装配每次移动都二次遍历选中实例。
const MAX_BOXES: usize = 256;
const GROUP: u32 = 8;

#[derive(Default)]
pub(super) struct Footprint {
    boxes: Vec<(Box3, Mat4)>,
    stale: bool,
}

impl Footprint {
    // moved 到下一次 sync 之间也允许绘制：期间只能按全屏解析，不能沿用旧边界。
    pub fn invalidate(&mut self) {
        self.stale = true;
    }

    pub fn refresh(&mut self, world: &mut World, ids: &HashSet<Entity>) {
        if !self.stale {
            return;
        }
        self.stale = false;
        self.boxes.clear();
        if ids.is_empty() || ids.len() > MAX_BOXES {
            return;
        }
        world.init_resource::<Bounds>();
        world.resource_scope(|w, mut cache: Mut<Bounds>| {
            for &id in ids {
                let Some(node) = w.get::<Node>(id) else { break };
                let Some(bounds) = w.get::<Geometry>(id).and_then(|g| cache.get(g)) else {
                    break;
                };
                self.boxes.push((bounds, node.global));
            }
        });
        // 一个失效实体也不能导致其他已提交至 GPU 的几何被局部矩形漏掉。
        if self.boxes.len() != ids.len() {
            self.boxes.clear();
        }
    }

    pub fn project(&self, vp: Mat4, size: [u32; 2]) -> Region {
        let full = Region::full(size);
        if self.stale || self.boxes.is_empty() {
            return full;
        }
        let extent = UVec2::from(size);
        let half = extent.as_vec2() * 0.5;
        let mut lo = extent;
        let mut hi = UVec2::ZERO;
        for &(bounds, model) in &self.boxes {
            let Some((a, b)) = projected(bounds, model, vp) else {
                return full;
            };
            // 最宽 3 px 线的半径、交点与相邻深度样本的间距、抗锯齿半径。
            let pixel = |v: Vec2| v.clamp(Vec2::ZERO, extent.as_vec2()).as_uvec2();
            let first = pixel(((a + 1.) * half - 3.).floor());
            let end = pixel(((b + 1.) * half + 3.).ceil());
            if first.cmplt(end).all() {
                lo = lo.min(first);
                hi = hi.max(end);
            }
        }
        if lo.cmpge(hi).any() {
            return Region::default();
        }
        // 起点对齐到原始工作组网格，不能改变相邻样本判边与原子合并的归属。
        let origin = lo / GROUP * GROUP;
        let end = ((hi + (GROUP - 1)) / GROUP * GROUP).min(extent);
        Region {
            origin: origin.to_array(),
            size: (end - origin).to_array(),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) struct Region {
    pub origin: [u32; 2],
    pub size: [u32; 2],
}

impl Region {
    pub fn full(size: [u32; 2]) -> Self {
        Self {
            origin: [0, 0],
            size,
        }
    }
}

// 齐次 w 同号且为正时，投影盒的极值由八角给出。跨眼平面时退回全屏。
// 按两次矩阵乘加的绝对项估算浮点误差，避免大坐标抵消后漏掉视口边缘。
fn projected(bounds: Box3, model: Mat4, vp: Mat4) -> Option<(Vec2, Vec2)> {
    let mag = bounds.min.abs().max(bounds.max.abs()).extend(1.);
    let error = (vp.abs() * (model.abs() * mag)) * (16. * f32::EPSILON);
    if !error.is_finite() {
        return None;
    }
    let mut lo = Vec2::splat(f32::INFINITY);
    let mut hi = -lo;
    for x in [bounds.min.x, bounds.max.x] {
        for y in [bounds.min.y, bounds.max.y] {
            for z in [bounds.min.z, bounds.max.z] {
                let p = vp * (model * Vec4::new(x, y, z, 1.));
                if p.w <= error.w || !p.is_finite() {
                    return None;
                }
                let ndc = Vec2::new(p.x, -p.y) / p.w;
                let margin = (Vec2::new(error.x, error.y) + ndc.abs() * error.w) / (p.w - error.w);
                if !margin.is_finite() {
                    return None;
                }
                lo = lo.min(ndc - margin);
                hi = hi.max(ndc + margin);
            }
        }
    }
    Some((lo, hi))
}
