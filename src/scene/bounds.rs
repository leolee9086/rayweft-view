//! 文档内共享的局部包围盒。网格不可变，移动实例时只需读取新的 Node.global。
use super::{Geometry, Primitive};
use bevy_ecs::prelude::Resource;
use glam::Vec3;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Box3 {
    pub min: Vec3,
    pub max: Vec3,
}

impl Box3 {
    // 对仿射基逐分量取绝对值，旋转、镜像、非等比父级都能包住八个角。
    pub(crate) fn transformed(self, matrix: glam::Mat4) -> Self {
        let half = (self.max - self.min) * 0.5;
        let center = matrix.transform_point3(self.min + half);
        let extent = glam::Mat3::from_mat4(matrix).abs() * half;
        Self {
            min: center - extent,
            max: center + extent,
        }
    }
}

// 保留弱引用，避免地址被另一份几何重用，不延长顶点数组的生命周期。
#[derive(Default, Resource)]
pub(crate) struct Bounds(HashMap<usize, (Weak<[Primitive]>, Option<Box3>)>);

impl Bounds {
    pub fn get(&mut self, g: &Geometry) -> Option<Box3> {
        self.0
            .entry(g.0.as_ptr() as usize)
            .or_insert_with(|| {
                let mut min = Vec3::splat(f32::INFINITY);
                let mut max = -min;
                for p in g.0.iter().flat_map(|p| &p.positions) {
                    let v = Vec3::from(*p);
                    min = min.min(v);
                    max = max.max(v);
                }
                let bounds = (min.is_finite() && max.is_finite()).then_some(Box3 { min, max });
                (Arc::downgrade(&g.0), bounds)
            })
            .1
    }

    pub fn prune(&mut self) {
        self.0.retain(|_, (g, _)| g.strong_count() > 0);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}
