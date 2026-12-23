//! 以裁剪面为图纸。正交坐标的单位仍是世界米；非均匀缩放和剪切不能把圆截面画扁。
use super::{Point, Segment};
use crate::clipping::{Visibility, slice::Face};
use anyhow::{Context, Result, ensure};
use bevy_ecs::entity::Entity;
use glam::{DVec2, DVec3, Mat4};

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    /// 单独保留平移和相对偏移。大坐标场景先减原点才能投影毫米级细部。
    anchor: DVec3,
    offset: DVec3,
    pub u: DVec3,
    pub v: DVec3,
    /// 从保留侧指向移除侧。
    pub outward: DVec3,
    pub face: Face,
}

impl Frame {
    pub(super) fn new(scope: &Visibility, face: Face) -> Result<Self> {
        let b = scope
            .boxes()
            .get(face.volume)
            .context("没有这个生效的裁剪框")?;
        let (lower, upper) = b.shape.bounds();
        let bound = if face.upper { upper } else { lower }
            .get(face.axis)
            .copied()
            .flatten()
            .context("裁剪框没有这个面")?;
        let rows = b.local_from_world.as_dmat3();
        let basis = rows.inverse();
        let normal = rows.transpose().col(face.axis).normalize();
        let outward = if face.upper { normal } else { -normal };
        let offset = basis.col(face.axis) * f64::from(bound);
        let u = basis.col((face.axis + 1) % 3).normalize();
        let v = outward.cross(u).normalize();
        let u = v.cross(outward);
        ensure!(offset.is_finite() && v.is_finite(), "无法建立截面坐标系");
        Ok(Self {
            anchor: b.origin.as_dvec3(),
            offset,
            u,
            v,
            outward,
            face,
        })
    }

    pub fn world(&self, point: Point) -> DVec3 {
        self.anchor + (self.offset + self.u * point[0] + self.v * point[1])
    }

    /// 射线从移除侧进入保留侧。先在框附近相减，避免大坐标吞掉毫米偏移。
    pub(super) fn intersect(&self, origin: DVec3, direction: DVec3) -> Option<(f64, Point)> {
        let forward = -direction.dot(self.outward);
        if forward <= 0. {
            return None;
        }
        let delta = (origin - self.anchor) - self.offset;
        let t = delta.dot(self.outward) / forward;
        let p = delta + direction * t;
        (t.is_finite() && p.is_finite()).then(|| (t, [self.u.dot(p), self.v.dot(p)]))
    }

    /// 面上投点逆变换到几何实例。与 projector 一样，先相减再乘基，
    /// 大场景中不能把 world(point) 舍入到单精度后再逆变换。
    pub(super) fn instance_point(&self, world: Mat4, [u, v]: Point) -> Result<DVec3> {
        let basis = glam::Mat3::from_mat4(world).as_dmat3();
        let delta = (self.anchor - world.w_axis.truncate().as_dvec3()) + self.offset;
        let local = basis.inverse() * (delta + self.u * u + self.v * v);
        ensure!(local.is_finite(), "填充需要可逆的几何实例变换");
        Ok(local)
    }

    pub(super) fn projector(&self, world: Mat4) -> impl Fn(DVec3) -> Point {
        let linear = glam::Mat3::from_mat4(world).as_dmat3();
        let delta = (world.w_axis.truncate().as_dvec3() - self.anchor) - self.offset;
        move |p| {
            let p = delta + linear * p;
            [self.u.dot(p), self.v.dot(p)]
        }
    }

    /// 按本实例的过滤器限制图纸。平行且更紧的面会让整张图消失；相反侧恰好
    /// 重合时没有厚度，不能据此推断一个有面积的截面。重复同向框允许分别查询。
    pub(super) fn limits(&self, scope: &Visibility, id: Entity) -> Option<Vec<Limit>> {
        // 以框锚点为原点，保留原始平面方程。先转正交基再判断重合会引入
        // 逆矩阵往返误差，把同向重复面判成更紧的框。
        let planes = scope.planes(id, |b| {
            let local = b.local_from_world.as_dmat3();
            (local, local * (self.anchor - b.origin.as_dvec3()))
        });
        let source = planes.iter().find(|p| p.face == self.face)?;
        let n = source.normal;
        let axis = n.abs().max_position();
        let mut limits = vec![];
        for p in &planes {
            if p.face == self.face {
                continue;
            }
            // 两个法向都来自 f32 行向量，乘积可在 f64 精确表示。平行时在
            // 法向最大分量处交叉相乘，保留相邻浮点数表达的真实薄层。
            if n.cross(p.normal) == DVec3::ZERO {
                let d = (p.offset * n[axis] - source.offset * p.normal[axis]) * n[axis].signum();
                let opposite = n[axis] * p.normal[axis] < 0.;
                if d < 0. || (d == 0. && opposite) {
                    return None;
                }
                continue;
            }
            limits.push(Limit {
                normal: DVec2::new(p.normal.dot(self.u), p.normal.dot(self.v)),
                offset: p.normal.dot(self.offset) + p.offset,
            });
        }
        Some(limits)
    }
}

pub(super) struct Limit {
    normal: DVec2,
    offset: f64,
}

impl Limit {
    fn distance(&self, p: Point) -> f64 {
        self.normal.dot(p.into()) + self.offset
    }

    fn crossing(a: Point, b: Point, da: f64, db: f64) -> Point {
        ((DVec2::from(a) * db.abs() + DVec2::from(b) * da.abs()) / (da.abs() + db.abs())).to_array()
    }

    pub(super) fn segment(&self, [a, b]: Segment) -> Option<Segment> {
        let (da, db) = (self.distance(a), self.distance(b));
        match (da >= 0., db >= 0.) {
            (true, true) => Some([a, b]),
            (false, false) => None,
            (true, false) if da > 0. => Some([a, Self::crossing(a, b, da, db)]),
            (false, true) if db > 0. => Some([Self::crossing(a, b, da, db), b]),
            _ => None,
        }
    }

    /// 只裁凸的工作边界，不拿逐边算法直接裁非凸带孔截面。
    pub(super) fn window(&self, polygon: &[Point], out: &mut Vec<Point>) {
        out.clear();
        let mut a = polygon[polygon.len() - 1];
        let mut da = self.distance(a);
        for &b in polygon {
            let db = self.distance(b);
            if (da < 0. && db > 0.) || (da > 0. && db < 0.) {
                out.push(Self::crossing(a, b, da, db));
            }
            if db >= 0. {
                out.push(b);
            }
            a = b;
            da = db;
        }
    }
}
