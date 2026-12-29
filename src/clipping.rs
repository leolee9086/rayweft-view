//! 同一局部盒表达单面、夹层和有向框。实例筛选在文档内解析，几何不读取选区。
use anyhow::{Result, ensure};
use bevy_ecs::prelude::{Entity, Resource};
use glam::{Mat3, Mat4, Vec3, Vec4};
use std::{collections::HashSet, sync::Arc};

pub mod section;
pub mod slice;
mod table;
pub(crate) use table::{Rows, Table};

/// 缺省面在内部用无穷表示；外部输入仍要求每个启用面有限。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipVolume {
    min: Vec3,
    max: Vec3,
}

impl ClipVolume {
    pub fn new(lower: [Option<f32>; 3], upper: [Option<f32>; 3]) -> Result<Self> {
        ensure!(
            lower.iter().chain(&upper).flatten().all(|n| n.is_finite()),
            "裁剪面必须是有限数值"
        );
        let min = Vec3::from_array(lower.map(|v| v.unwrap_or(f32::NEG_INFINITY)));
        let max = Vec3::from_array(upper.map(|v| v.unwrap_or(f32::INFINITY)));
        ensure!(min.cmplt(max).all(), "对向裁剪面必须有正间距");
        Ok(Self { min, max })
    }

    pub fn bounds(self) -> ([Option<f32>; 3], [Option<f32>; 3]) {
        let finite = |n: f32| n.is_finite().then_some(n);
        (
            self.min.to_array().map(finite),
            self.max.to_array().map(finite),
        )
    }

    /// 镜头快捷入口已检查距离范围。除此面外不启用任何面。
    pub(crate) fn behind(distance: f32) -> Self {
        Self {
            min: Vec3::NEG_INFINITY,
            max: Vec3::new(f32::INFINITY, f32::INFINITY, -distance),
        }
    }

    /// 仅用于已知绑定到镜头、无过滤且只影响首段的盒。
    pub(crate) fn projection_near(self) -> Option<f32> {
        let distance = -self.max.z;
        (distance.is_finite() && distance > 0. && self == Self::behind(distance))
            .then_some(distance)
    }

    pub fn contains(self, local: Vec3) -> bool {
        local.cmpge(self.min).all() && local.cmple(self.max).all()
    }

    pub fn interval(self, origin: Vec3, dir: Vec3, range: Interval) -> Option<Interval> {
        range.intersect_box(self.min, self.max, origin, dir)
    }
}

/// 与输入射线同一参数空间的闭区间。支持只有一个交点的扁平网格包围盒。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interval {
    pub start: f32,
    pub end: f32,
}

impl Interval {
    pub const FORWARD: Self = Self {
        start: 0.,
        end: f32::INFINITY,
    };

    pub(crate) fn intersect_box(mut self, min: Vec3, max: Vec3, o: Vec3, d: Vec3) -> Option<Self> {
        for i in 0..3 {
            if d[i] == 0. {
                if o[i] < min[i] || o[i] > max[i] {
                    return None;
                }
                continue;
            }
            let a = (min[i] - o[i]) / d[i];
            let b = (max[i] - o[i]) / d[i];
            self.start = self.start.max(a.min(b));
            self.end = self.end.min(a.max(b));
        }
        (self.start.is_finite() && self.start <= self.end).then_some(self)
    }
}

/// 已解析到本世界的实例集合。None 表示全部，Some(空集) 表示一个也不选。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub include: Option<HashSet<Entity>>,
    pub exclude: HashSet<Entity>,
}

impl Filter {
    pub fn accepts(&self, id: Entity) -> bool {
        self.include.as_ref().is_none_or(|s| s.contains(&id)) && !self.exclude.contains(&id)
    }
}

/// 从局部盒与世界变换求值一次。先减平移再乘逆基，避免大坐标的两项相消。
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    shape: ClipVolume,
    origin: Vec3,
    local_from_world: Mat3,
    filter: Arc<Filter>,
}

impl Placed {
    pub fn new(shape: ClipVolume, world: Mat4, filter: Filter) -> Result<Self> {
        Self::shared(shape, world, Arc::new(filter))
    }

    pub(crate) fn shared(shape: ClipVolume, world: Mat4, filter: Arc<Filter>) -> Result<Self> {
        ensure!(
            world.is_finite() && world.transpose().w_axis == Vec4::W,
            "裁剪框变换必须是有限仿射变换"
        );
        let basis = Mat3::from_mat4(world);
        let det = basis.determinant();
        ensure!(det.is_finite() && det != 0., "裁剪框变换不可逆");
        let local_from_world = basis.inverse();
        ensure!(local_from_world.is_finite(), "裁剪框逆变换溢出");
        Ok(Self {
            shape,
            origin: world.w_axis.truncate(),
            local_from_world,
            filter,
        })
    }

    fn local(&self, point: Vec3) -> Vec3 {
        self.local_from_world * (point - self.origin)
    }

    pub fn contains(&self, point: Vec3) -> bool {
        self.shape.contains(self.local(point))
    }

    pub fn interval(&self, origin: Vec3, dir: Vec3, range: Interval) -> Option<Interval> {
        // 非等比缩放和镜像下也不能重新单位化方向。
        self.shape
            .interval(self.local(origin), self.local_from_world * dir, range)
    }
}

/// 只读可见性快照。绑定和过滤在修改时冻结，不把 ECS 查询带进渲染器。
#[derive(Clone, Default, Resource)]
// 仅文档快照有与槽位同序的框实体。渲染等价性仍只比较几何及筛选，不因身份变化清空累积。
pub struct Visibility(
    Arc<[Placed]>,
    Arc<[Entity]>,
    Arc<std::sync::Mutex<section::CapCache>>,
    // 与裁剪框正交：没有任何框的文档也可能有隐藏分支。
    Arc<HashSet<Entity>>,
    // 冻结时即区分几何和辅助图标，离线任务和无逐实例绑定的渲染器都无需回查文档。
    bool,
);

impl Visibility {
    pub fn new(boxes: Vec<Placed>) -> Self {
        Self(
            boxes.into(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            false,
        )
    }

    pub(crate) fn mounted(
        rows: Vec<(Entity, Placed)>,
        hidden: Arc<HashSet<Entity>>,
        hides_geometry: bool,
    ) -> Self {
        let (ids, boxes): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        Self(
            boxes.into(),
            ids.into(),
            Arc::default(),
            hidden,
            hides_geometry,
        )
    }

    pub fn hides_geometry(&self) -> bool {
        self.4
    }

    /// 冻结机位下的几何和灯具掩码。对辅助图标不可见的框仍然参与裁剪。
    pub fn hidden(&self, id: Entity) -> bool {
        self.3.contains(&id)
    }

    pub fn hidden_ids(&self) -> &HashSet<Entity> {
        &self.3
    }

    pub(crate) fn same_mask(&self, hidden: &Arc<HashSet<Entity>>) -> bool {
        Arc::ptr_eq(&self.3, hidden) || self.3 == *hidden
    }

    pub(crate) fn owner(&self, volume: usize) -> Option<Entity> {
        self.1.get(volume).copied()
    }

    pub fn contains(&self, id: Entity, point: Vec3) -> bool {
        if self.hidden(id) {
            return false;
        }
        self.0
            .iter()
            .all(|b| !b.filter.accepts(id) || b.contains(point))
    }

    pub fn interval(&self, id: Entity, o: Vec3, d: Vec3, range: Interval) -> Option<Interval> {
        if self.hidden(id) {
            return None;
        }
        self.0
            .iter()
            .filter(|b| b.filter.accepts(id))
            .try_fold(range, |r, b| b.interval(o, d, r))
    }
}

impl PartialEq for Visibility {
    fn eq(&self, other: &Self) -> bool {
        // 静帧只比较共享指针；重新求值的等价机位也不应清空累积。
        self.same_snapshot(other) || (self.0 == other.0 && self.3 == other.3 && self.4 == other.4)
    }
}

impl Visibility {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn same_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) && Arc::ptr_eq(&self.3, &other.3)
    }

    pub(crate) fn boxes(&self) -> &[Placed] {
        &self.0
    }
}

impl Placed {
    pub(crate) fn same_filter(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.filter, &other.filter) || self.filter == other.filter
    }

    pub(crate) fn included(&self) -> Option<&HashSet<Entity>> {
        self.filter.include.as_ref()
    }

    pub(crate) fn unrestricted(&self) -> bool {
        self.filter.include.is_none() && self.filter.exclude.is_empty()
    }

    pub(crate) fn applies(&self, id: Entity) -> bool {
        self.filter.accepts(id)
    }

    /// 每个局部轴一行，先减原点再做点积。未启用的面由有限浮点极值替代。
    pub(crate) fn rows(&self) -> [[f32; 4]; 6] {
        let rows = self.local_from_world.transpose();
        [
            self.origin.extend(0.).to_array(),
            rows.x_axis.extend(0.).to_array(),
            rows.y_axis.extend(0.).to_array(),
            rows.z_axis.extend(0.).to_array(),
            self.shape
                .min
                .max(Vec3::splat(f32::MIN))
                .extend(0.)
                .to_array(),
            self.shape
                .max
                .min(Vec3::splat(f32::MAX))
                .extend(0.)
                .to_array(),
        ]
    }
}

#[cfg(test)]
#[path = "../tests/unit/clipping.rs"]
mod tests;
