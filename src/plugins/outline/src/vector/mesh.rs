//! 先按几何位置焊接，再按无向边归组。UV、材质和拆分法线不能在平面上留下三角线。
use super::{EPS, Part};
use anyhow::{Context, Result, ensure};
use glam::DVec3;
use std::collections::HashMap;

pub(super) struct Mesh {
    pub points: Vec<DVec3>,
    pub faces: Vec<[u32; 3]>,
    pub edges: Vec<Edge>,
}

pub(super) struct Edge {
    pub ends: [u32; 2],
    // 开边和非流形边保守地按轮廓候选处理。双面边保留邻接，
    // 同一条硬棱换个视角也可能成为物体轮廓。
    sides: Option<[u32; 2]>,
    sharp: bool,
}

impl Edge {
    pub fn candidate(&self, projected: &[DVec3]) -> Option<super::symbol::Role> {
        use super::symbol::Role;
        let Some(sides) = self.sides else {
            return Some(Role::Contour);
        };
        let [a, b] = self.ends.map(|i| projected[i as usize].truncate());
        let [x, y] = sides.map(|i| (b - a).perp_dot(projected[i as usize].truncate() - a));
        // 对面两个顶点投影在同侧，说明此处是视图的轮廓而非内部细分线。
        // 一个面恰好侧对相机时也交给精确消隐；无需依赖面片绕序。
        if x * y >= 0. {
            Some(Role::Contour)
        } else {
            self.sharp.then_some(Role::Crease)
        }
    }
}

impl Mesh {
    pub fn build<'a>(parts: impl IntoIterator<Item = Part<'a>>, angle: f64) -> Result<Self> {
        let mut points = Vec::new();
        let mut faces = Vec::new();
        let mut ids = HashMap::new();
        let mut lo = DVec3::splat(f64::INFINITY);
        let mut hi = -lo;
        for part in parts {
            let (triangles, remainder) = part.indices.as_chunks::<3>();
            ensure!(remainder.is_empty(), "存在不完整的三角形");
            let world = part.world.as_dmat4();
            // 只展开被索引引用的点。未使用的远处顶点不能改变整张图的比例。
            let mut local = vec![u32::MAX; part.positions.len()];
            for tri in triangles {
                let mut face = [0; 3];
                for (v, &index) in face.iter_mut().zip(tri) {
                    let i = index as usize;
                    let slot = local.get_mut(i).context("选区的三角形顶点索引越界")?;
                    if *slot == u32::MAX {
                        let p =
                            world.transform_point3(glam::Vec3::from(part.positions[i]).as_dvec3());
                        ensure!(p.is_finite(), "选区含无效坐标或变换");
                        let key = p.to_array().map(|x| if x == 0. { 0 } else { x.to_bits() });
                        let next = u32::try_from(points.len()).context("矢量稿顶点过多")?;
                        *slot = *ids.entry(key).or_insert_with(|| {
                            points.push(p);
                            lo = lo.min(p);
                            hi = hi.max(p);
                            next
                        });
                    }
                    *v = *slot;
                }
                faces.push(face);
            }
        }
        drop(ids);
        let span = (hi - lo).max_element();
        ensure!(
            span.is_finite() && span > 0.,
            "选区没有可导出的非退化三角形"
        );
        let center = (hi + lo) * 0.5;
        for p in &mut points {
            *p = (*p - center) / span;
        }
        faces.retain(|face| {
            let [a, b, c] = face.map(|i| points[i as usize]);
            (b - a).cross(c - a).length_squared() > EPS.powi(4)
        });
        ensure!(!faces.is_empty(), "选区只有退化三角形");

        let mut adj = Vec::with_capacity(3 * faces.len());
        for &[a, b, c] in &faces {
            for (u, v, w) in [(a, b, c), (b, c, a), (c, a, b)] {
                adj.push([u.min(v), u.max(v), w]);
            }
        }
        adj.sort_unstable();
        adj.dedup();
        let mut edges = Vec::new();
        let threshold = angle.to_radians().cos();
        for group in adj.chunk_by(|a, b| a[..2] == b[..2]) {
            let [u, v, w] = group[0];
            let mut sides = None;
            let mut sharp = false;
            if group.len() == 2 {
                let t = group[1][2];
                let a = points[u as usize];
                let axis = points[v as usize] - a;
                let side = |i: u32| axis.cross(points[i as usize] - a).normalize();
                // 两个三角形独立绕序；用相同有向边重建法向，平面内应当反向。
                let cosine = -side(w).dot(side(t));
                if cosine >= 1. - 1e-12 {
                    continue;
                }
                sides = Some([w, t]);
                sharp = cosine <= threshold + 1e-12;
            }
            edges.push(Edge {
                ends: [u, v],
                sides,
                sharp,
            });
        }
        Ok(Self {
            points,
            faces,
            edges,
        })
    }
}
