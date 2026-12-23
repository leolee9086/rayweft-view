//! 逐实例准备一次半空间，逐三角形复用两个凸多边形缓冲。结果留在原三角形的重心域，
//! 既可插值网格属性，也能在所有框求交后取出真正剩下的截线，不修改源网格。
use super::Visibility;
use anyhow::{Result, ensure};
use bevy_ecs::entity::Entity;
use glam::{DVec3, Mat4, Vec4};

/// 框号属于当前不可变快照，不是跨文档实体号。轴按局部 X、Y、Z 编号。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Face {
    pub volume: usize,
    pub axis: usize,
    pub upper: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Corner {
    /// 权重与调用者给出的三个顶点一一对应，坐标、纹理和法线都来自同一处。
    pub weights: DVec3,
    /// 前一顶点到本顶点的有向边来自哪个裁剪面。原边、贴边和共面不发截线。
    pub incoming: Option<Face>,
}

#[derive(Debug)]
pub enum Slice<'a> {
    Inside,
    Outside,
    /// 仍按源三角形绕序排列；首尾相连，不重复首点。
    Cut(&'a [Corner]),
}

#[derive(Clone, Copy)]
pub(super) struct Plane {
    pub(super) face: Face,
    pub(super) normal: DVec3,
    pub(super) offset: f64,
}

#[derive(Default)]
pub struct Slicer {
    planes: Vec<Plane>,
    polygon: Vec<Corner>,
    scratch: Vec<Corner>,
}

impl Visibility {
    /// 从网格局部直接映到框局部。先在双精度下减去两个原点，再合并线性部分，
    /// 避免小网格远离世界原点时把顶点先舍入到同一个世界坐标。
    pub fn slicer(&self, id: Entity, world: Mat4) -> Result<Slicer> {
        ensure!(
            world.is_finite() && world.transpose().w_axis == Vec4::W,
            "实例变换必须是有限仿射变换"
        );
        let basis = glam::Mat3::from_mat4(world).as_dmat3();
        let origin = world.w_axis.truncate().as_dvec3();
        Ok(Slicer {
            planes: self.planes(id, |b| {
                let local = b.local_from_world.as_dmat3();
                (local * basis, local * (origin - b.origin.as_dvec3()))
            }),
            ..Slicer::default()
        })
    }

    /// 裁网格和截面图使用同一组适用面。区别仅在于输入坐标系：网格局部或切面正交坐标。
    pub(super) fn planes(
        &self,
        id: Entity,
        basis: impl Fn(&super::Placed) -> (glam::DMat3, DVec3),
    ) -> Vec<Plane> {
        let mut out = Vec::new();
        for (volume, b) in self
            .boxes()
            .iter()
            .enumerate()
            .filter(|(_, b)| b.applies(id))
        {
            let (linear, delta) = basis(b);
            let rows = linear.transpose();
            let (min, max) = b.shape.bounds();
            for axis in 0..3 {
                for (upper, bound) in [(false, min[axis]), (true, max[axis])] {
                    let Some(value) = bound else { continue };
                    // 统一约定有符号值非负为保留，负缩放也不需要交换上下界。
                    let sign = if upper { -1. } else { 1. };
                    out.push(Plane {
                        face: Face {
                            volume,
                            axis,
                            upper,
                        },
                        normal: rows.col(axis) * sign,
                        offset: (delta[axis] - f64::from(value)) * sign,
                    });
                }
            }
        }
        out
    }
}

impl Plane {
    pub(super) fn distances(&self, points: [DVec3; 3]) -> DVec3 {
        DVec3::from(points.map(|p| self.normal.dot(p) + self.offset))
    }
}

impl Slicer {
    /// 先在一个无限平面上找完整交线，再在二维中限制截面区域。
    /// 若先逐三角形裁完所有面，窄框完全落在实心截面内时连一条线都不剩。
    pub(super) fn isolate(&mut self, face: Face) -> Option<Plane> {
        self.planes.retain(|p| p.face == face);
        self.planes.first().copied()
    }

    pub fn unrestricted(&self) -> bool {
        self.planes.is_empty()
    }

    /// 只需检查未被切分的原三角形。整留和整去三角形若共享非零长度的边，
    /// 这条边必然在至少一个裁剪平面上。复用 triangle 的同一距离判据。
    pub(crate) fn boundary_edges(
        &self,
        points: [[f32; 3]; 3],
    ) -> impl Iterator<Item = [[f32; 3]; 2]> + '_ {
        let p = points.map(|v| glam::Vec3::from(v).as_dvec3());
        let mut edges = [false; 3];
        for plane in &self.planes {
            let on = p.map(|v| plane.normal.dot(v) + plane.offset == 0.);
            for i in 0..3 {
                edges[i] |= on[i] && on[(i + 1) % 3];
            }
        }
        (0..3)
            .filter(move |&i| edges[i])
            .map(move |i| [points[i], points[(i + 1) % 3]])
    }

    /// 输入为已校验的有限网格局部坐标。全留和全去的常见情形不分配顶点。
    pub fn triangle(&mut self, points: [[f32; 3]; 3]) -> Slice<'_> {
        self.polygon.clear();
        let points = points.map(|p| glam::Vec3::from(p).as_dvec3());
        for plane in &self.planes {
            let d = plane.distances(points);
            if d.min_element() >= 0. {
                continue;
            }
            // 只剩线或点不形成表面；全共面已由上一个分支保留。
            if d.max_element() <= 0. {
                return Slice::Outside;
            }
            if self.polygon.is_empty() {
                self.polygon
                    .extend([DVec3::X, DVec3::Y, DVec3::Z].map(|weights| Corner {
                        weights,
                        incoming: None,
                    }));
            }
            self.scratch.clear();
            clip(&self.polygon, &mut self.scratch, d, plane.face);
            if self.scratch.len() < 3 {
                return Slice::Outside;
            }
            std::mem::swap(&mut self.polygon, &mut self.scratch);
        }
        if self.polygon.is_empty() {
            Slice::Inside
        } else {
            Slice::Cut(&self.polygon)
        }
    }
}

/// 只在严格跨越时生成交点。进入保留区所产生的新边归当前面；离开时
/// 截短原边并继承它的来源。后续面能删掉整条截线，不会留下过期端点。
fn clip(from: &[Corner], to: &mut Vec<Corner>, distances: DVec3, face: Face) {
    let distance = |w: DVec3| {
        let d = w.dot(distances);
        // 重复平面对已插值点的点积可能只有浮点尾差。误差界随三个乘积缩放，
        // 不用固定世界单位容差吞掉很薄的夹层。
        if d.abs() <= 8. * f64::EPSILON * w.dot(distances.abs()) {
            0.
        } else {
            d
        }
    };
    let mut a = from[from.len() - 1];
    let mut da = distance(a.weights);
    for &b in from {
        let db = distance(b.weights);
        if (da < 0. && db > 0.) || (da > 0. && db < 0.) {
            // 对称权重使相邻三角形按相反方向访问同一条边时得到同一交点。
            let weights = (a.weights * db.abs() + b.weights * da.abs()) / (da.abs() + db.abs());
            to.push(Corner {
                weights,
                incoming: if da < 0. { Some(face) } else { b.incoming },
            });
        }
        if db >= 0. {
            let incoming = if da < 0. && db == 0. {
                Some(face)
            } else {
                b.incoming
            };
            to.push(Corner { incoming, ..b });
        }
        a = b;
        da = db;
    }
}

#[cfg(test)]
#[path = "../../tests/unit/clip_slice.rs"]
mod tests;
