//! 真实几何高度置换：按材质分组细分三角面，沿法线移动顶点，直接改光追几何（轮廓、阴影、反射随之改变）。
//! 纯 CPU、确定性；只在置换参数或几何变化时调用，不在渲染循环里。
//! 细分（拓扑）只在细分级别、高度源或 UV 映射变化时重做；只改幅度时复用已细分的形状，仅重算顶点位置。
use anyhow::{Result, bail};
use image::RgbaImage;
use rayweft_material_api::Recipe;
use std::sync::Arc;
use threert_render::world::Geometry;

/// 每条边最多的段数：2^3 = 8。
pub const MAX_REFINE: u32 = rayweft_material_api::MAX_REFINE;
/// 单个几何置换后的三角面上限。
pub const MAX_GEOMETRY_TRIANGLES: usize = 1_500_000;
/// 全场景被置换几何的三角面总上限。
pub const MAX_SCENE_TRIANGLES: usize = 4_000_000;

/// 一个材质的置换参数。
#[derive(Clone, Debug)]
pub struct Height {
    /// 峰谷幅度（米）；顶点位移 = (高度 - 0.5) * amplitude。
    pub amplitude: f32,
    /// 每条边 2^refine 段。
    pub refine: u32,
    /// 专用高度图（红通道）；None 时用基础色亮度。
    pub map: Option<Arc<RgbaImage>>,
    pub base: [f32; 4],
    pub base_map: Option<Arc<RgbaImage>>,
    pub repeat: [f32; 2],
    pub offset: [f32; 2],
    pub rotation: f32,
    /// 世界盒式投影的高度无法按物体空间取样，明确不置换。
    pub planar: bool,
}

/// 拓扑键：只含影响细分与每个顶点高度的量（不含幅度）。相同则复用已细分的形状。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topology {
    refine: u32,
    base: [u32; 3],
    repeat: [u32; 2],
    offset: [u32; 2],
    rotation: u32,
    map: usize,
    base_map: usize,
}

/// 比较键：拓扑 + 幅度。相同则不必重算几何。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    topology: Topology,
    amplitude: u32,
}

fn ptr(img: &Option<Arc<RgbaImage>>) -> usize {
    img.as_ref().map_or(0, |m| Arc::as_ptr(m) as usize)
}

impl Height {
    pub fn of(r: &Recipe) -> Self {
        let s = &r.settings;
        Self {
            amplitude: if s.height.is_finite() {
                s.height.max(0.)
            } else {
                0.
            },
            refine: s.height_refine.min(MAX_REFINE),
            map: if s.height_map {
                r.height_map.clone()
            } else {
                None
            },
            base: s.base,
            base_map: r.maps[0].clone(),
            repeat: s.repeat,
            offset: s.offset,
            rotation: s.degrees.to_radians(),
            planar: s.planar,
        }
    }
    /// 关闭（幅度为 0）或明确不支持（世界盒式投影）时不置换。
    pub fn off(&self) -> bool {
        self.amplitude <= 0. || self.planar
    }
    pub fn topology(&self) -> Topology {
        Topology {
            refine: self.refine,
            base: [
                self.base[0].to_bits(),
                self.base[1].to_bits(),
                self.base[2].to_bits(),
            ],
            repeat: [self.repeat[0].to_bits(), self.repeat[1].to_bits()],
            offset: [self.offset[0].to_bits(), self.offset[1].to_bits()],
            rotation: self.rotation.to_bits(),
            map: ptr(&self.map),
            base_map: ptr(&self.base_map),
        }
    }
    pub fn key(&self) -> Key {
        Key {
            topology: self.topology(),
            amplitude: self.amplitude.to_bits(),
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// 与着色器 mapped_uv 一致：先乘平铺，再绕原点旋转，最后加偏移；越界按重复贴图折回。
fn sample(img: &RgbaImage, u: f32, v: f32) -> [f32; 4] {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let x = ((u.rem_euclid(1.0) * w).floor() as u32).min(img.width().saturating_sub(1));
    let y = ((v.rem_euclid(1.0) * h).floor() as u32).min(img.height().saturating_sub(1));
    let p = img.get_pixel(x, y).0;
    [
        p[0] as f32 / 255.,
        p[1] as f32 / 255.,
        p[2] as f32 / 255.,
        p[3] as f32 / 255.,
    ]
}

/// 高度值 0..=1（0.5 为中性）。
/// `uv` 是贴图行坐标（v 向下）。外链模型直接传贴图行坐标；原生几何的 UV 是 v 向上，
/// 在 `shape` 里换算成 `[u, 1 - v]`。
pub(super) fn height_at(h: &Height, uv: [f32; 2]) -> f32 {
    let q = [uv[0] * h.repeat[0], uv[1] * h.repeat[1]];
    let (u, v) = if h.rotation == 0. {
        (q[0] + h.offset[0], q[1] + h.offset[1])
    } else {
        let (s, c) = h.rotation.sin_cos();
        (
            c * q[0] - s * q[1] + h.offset[0],
            s * q[0] + c * q[1] + h.offset[1],
        )
    };
    if let Some(img) = &h.map {
        return sample(img, u, v)[0];
    }
    if let Some(img) = &h.base_map {
        let p = sample(img, u, v);
        return luminance([
            srgb_to_linear(p[0]),
            srgb_to_linear(p[1]),
            srgb_to_linear(p[2]),
        ]);
    }
    luminance([h.base[0], h.base[1], h.base[2]])
}

/// 细分后的形状（顶点尚未位移）：几何、每顶点的 (高度 - 0.5)、每顶点的材质。
#[derive(Clone, Debug)]
pub struct Shape {
    pub geometry: Geometry,
    pub delta: Vec<f32>,
    pub material: Vec<u32>,
}

/// 几何分组里的材质是对象 `materials` 数组的槽号，不是材质编号：`slots` 把槽号映射到材质编号，
/// 超出数组的槽沿用对象的主材质 `primary`。返回的形状保留原槽号，回写时不再换算。
pub fn shape(
    g: &Geometry,
    heights: &[(u32, Height)],
    slots: &[u32],
    primary: u32,
    budget: usize,
) -> Result<Option<Shape>> {
    let groups: Vec<[u32; 3]> = if g.groups.is_empty() {
        vec![[0, g.indices.len() as u32, 0]]
    } else {
        g.groups.clone()
    };
    let material = |slot: u32| slots.get(slot as usize).copied().unwrap_or(primary);
    let find = |slot: u32| {
        heights
            .iter()
            .find(|(id, _)| *id == material(slot))
            .map(|(_, h)| h)
    };
    if !groups
        .iter()
        .any(|&[_, _, slot]| find(slot).is_some_and(|h| !h.off()))
    {
        return Ok(None);
    }
    let vcount = g.positions.len() / 3;
    if g.normals.len() != vcount * 3
        || g.uvs.len() != vcount * 2
        || !g.indices.len().is_multiple_of(3)
    {
        bail!("几何缺少法线或 UV，无法置换");
    }
    // 预算：先数置换后的三角面，超限直接拒绝而不是截断。
    let mut tris = 0usize;
    for &[_, count, slot] in &groups {
        let n = find(slot)
            .filter(|h| !h.off())
            .map_or(1, |h| 1usize << h.refine.min(MAX_REFINE));
        tris = tris.saturating_add((count as usize / 3).saturating_mul(n * n));
    }
    if tris > budget {
        bail!("置换后三角面 {tris} 超过预算 {budget}，请降低细分或关闭置换");
    }
    // 所有分组都参与置换时，原顶点没有任何索引引用，不复制到几何或包围盒。
    let keep = groups
        .iter()
        .any(|&[_, _, slot]| find(slot).is_none_or(Height::off));
    let mut out = Geometry {
        positions: if keep {
            g.positions.clone()
        } else {
            Vec::new()
        },
        normals: if keep { g.normals.clone() } else { Vec::new() },
        uvs: if keep { g.uvs.clone() } else { Vec::new() },
        indices: Vec::with_capacity(tris * 3),
        groups: Vec::with_capacity(groups.len()),
        colors: if keep { g.colors.clone() } else { Vec::new() },
    };
    let base = out.positions.len() / 3;
    let mut delta = vec![0f32; base];
    let mut owner = vec![u32::MAX; base];
    for &[start, count, slot] in &groups {
        let first = out.indices.len() as u32;
        let (s, e) = (
            start as usize,
            (start as usize).saturating_add(count as usize),
        );
        if e > g.indices.len() || count % 3 != 0 || start % 3 != 0 {
            bail!("几何分组越界");
        }
        match find(slot).filter(|h| !h.off()) {
            None => out.indices.extend_from_slice(&g.indices[s..e]),
            Some(h) => {
                let id = material(slot);
                let n = (1usize << h.refine.min(MAX_REFINE)).max(1);
                let mut at = vec![u32::MAX; (n + 1) * (n + 1)];
                for t in (s..e).step_by(3) {
                    let idx = [
                        g.indices[t] as usize,
                        g.indices[t + 1] as usize,
                        g.indices[t + 2] as usize,
                    ];
                    if idx.iter().any(|&i| i >= vcount) {
                        bail!("几何索引越界");
                    }
                    // 原三角形的面法线：插值法线退化时兜底。
                    let v = |i: usize| {
                        [
                            g.positions[i * 3],
                            g.positions[i * 3 + 1],
                            g.positions[i * 3 + 2],
                        ]
                    };
                    let (a, b, c) = (v(idx[0]), v(idx[1]), v(idx[2]));
                    let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                    let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                    let face = [
                        e1[1] * e2[2] - e1[2] * e2[1],
                        e1[2] * e2[0] - e1[0] * e2[2],
                        e1[0] * e2[1] - e1[1] * e2[0],
                    ];
                    let flen = (face[0] * face[0] + face[1] * face[1] + face[2] * face[2]).sqrt();
                    let face = if flen > 1e-20 {
                        [face[0] / flen, face[1] / flen, face[2] / flen]
                    } else {
                        [0.; 3]
                    };
                    for i in 0..=n {
                        for j in 0..=(n - i) {
                            let w = [
                                i as f32 / n as f32,
                                j as f32 / n as f32,
                                (n - i - j) as f32 / n as f32,
                            ];
                            let mut p = [0f32; 3];
                            let mut nn = [0f32; 3];
                            let mut uv = [0f32; 2];
                            for k in 0..3 {
                                let vi = idx[k];
                                for q in 0..3 {
                                    p[q] += w[k] * g.positions[vi * 3 + q];
                                    nn[q] += w[k] * g.normals[vi * 3 + q];
                                }
                                for q in 0..2 {
                                    uv[q] += w[k] * g.uvs[vi * 2 + q];
                                }
                            }
                            let len = (nn[0] * nn[0] + nn[1] * nn[1] + nn[2] * nn[2]).sqrt();
                            let nn = if len > 1e-12 {
                                [nn[0] / len, nn[1] / len, nn[2] / len]
                            } else {
                                face
                            };
                            out.positions.extend_from_slice(&p);
                            out.normals.extend_from_slice(&nn);
                            out.uvs.extend_from_slice(&uv);
                            if !g.colors.is_empty() && g.colors.len() == vcount * 3 {
                                let mut col = [0f32; 3];
                                for k in 0..3 {
                                    let vj = idx[k];
                                    for q in 0..3 {
                                        col[q] += w[k] * g.colors[vj * 3 + q];
                                    }
                                }
                                out.colors.extend_from_slice(&col);
                            }
                            // 原生几何的 UV 是 v 向上，贴图行坐标是 v 向下。
                            delta.push(height_at(h, [uv[0], 1. - uv[1]]) - 0.5);
                            owner.push(id);
                            at[i * (n + 1) + j] = (delta.len() - 1) as u32;
                        }
                    }
                    for i in 0..n {
                        for j in 0..(n - i) {
                            out.indices.extend_from_slice(&[
                                at[i * (n + 1) + j],
                                at[(i + 1) * (n + 1) + j],
                                at[i * (n + 1) + j + 1],
                            ]);
                            if i + j + 1 < n {
                                out.indices.extend_from_slice(&[
                                    at[(i + 1) * (n + 1) + j],
                                    at[(i + 1) * (n + 1) + j + 1],
                                    at[i * (n + 1) + j + 1],
                                ]);
                            }
                        }
                    }
                }
            }
        }
        // 槽号原样保留：回写的分组仍是对象 materials 数组的下标。
        out.groups
            .push([first, out.indices.len() as u32 - first, slot]);
    }
    if out.colors.len() != out.positions.len() {
        // 颜色长度与顶点数不匹配（原几何颜色异常）时整体丢弃颜色，不让引擎拒绝。
        out.colors.clear();
    }
    Ok(Some(Shape {
        geometry: out,
        delta,
        material: owner,
    }))
}

/// 按当前幅度把形状的顶点沿法线推移。只改位置，不重做细分。
pub fn place(shape: &Shape, amplitudes: &[(u32, f32)]) -> Geometry {
    let mut g = shape.geometry.clone();
    let amplitude = |m: u32| {
        amplitudes
            .iter()
            .find(|(id, _)| *id == m)
            .map_or(0., |(_, a)| *a)
    };
    for i in 0..shape.delta.len() {
        let d = shape.delta[i] * amplitude(shape.material[i]);
        if d == 0. {
            continue;
        }
        for q in 0..3 {
            g.positions[i * 3 + q] += g.normals[i * 3 + q] * d;
        }
    }
    // 由每个子面的斜率变化旋转平滑法线，平移的面、未参与的分组保留原法线。
    // 顶点只在同一原三角形内部共享，累加相邻子面后再归一化。
    use glam::{Quat, Vec3};
    let mut slopes = vec![Vec3::ZERO; shape.delta.len()];
    for tri in g.indices.as_chunks::<3>().0 {
        let [a, b, c] = tri.map(|i| i as usize);
        if shape.material[a] == u32::MAX {
            continue;
        }
        let face = |positions: &[f32]| {
            let point = |i: usize| Vec3::from_slice(&positions[3 * i..]);
            (point(b) - point(a))
                .cross(point(c) - point(a))
                .try_normalize()
        };
        let (Some(before), Some(after)) = (face(&shape.geometry.positions), face(&g.positions))
        else {
            continue;
        };
        let rot = Quat::from_rotation_arc(before, after);
        for i in [a, b, c] {
            slopes[i] += rot * Vec3::from_slice(&g.normals[3 * i..]);
        }
    }
    for (n, dst) in slopes.into_iter().zip(g.normals.as_chunks_mut::<3>().0) {
        if let Some(normal) = n.try_normalize() {
            dst.copy_from_slice(&normal.to_array());
        }
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane(n: u32) -> Geometry {
        // n×n 网格，UV 0..1，法线 +Y，单个分组，槽 0。
        let mut g = Geometry::default();
        for j in 0..=n {
            for i in 0..=n {
                g.positions
                    .extend_from_slice(&[i as f32 / n as f32, 0., j as f32 / n as f32]);
                g.normals.extend_from_slice(&[0., 1., 0.]);
                g.uvs
                    .extend_from_slice(&[i as f32 / n as f32, j as f32 / n as f32]);
            }
        }
        for j in 0..n {
            for i in 0..n {
                let a = j * (n + 1) + i;
                let (b, c, d) = (a + 1, a + n + 1, a + n + 2);
                g.indices.extend_from_slice(&[a, b, d, a, d, c]);
            }
        }
        g.groups.push([0, g.indices.len() as u32, 0]);
        g
    }

    fn height(amplitude: f32, refine: u32, base: [f32; 4]) -> Height {
        Height {
            amplitude,
            refine,
            map: None,
            base,
            base_map: None,
            repeat: [1.; 2],
            offset: [0.; 2],
            rotation: 0.,
            planar: false,
        }
    }

    fn build(g: &Geometry, hs: &[(u32, Height)], slots: &[u32], primary: u32) -> Option<Geometry> {
        let s = shape(g, hs, slots, primary, MAX_GEOMETRY_TRIANGLES).unwrap()?;
        let amps: Vec<(u32, f32)> = hs.iter().map(|(m, h)| (*m, h.amplitude)).collect();
        Some(place(&s, &amps))
    }

    #[test]
    fn displacement_moves_vertices_along_normals_and_refines_triangles() {
        let g = plane(1);
        let h = height(0.2, 1, [1., 1., 1., 1.]);
        let out = build(&g, &[(7, h)], &[7], 0).unwrap();
        // 2 个三角形 × 4 = 8 个。
        assert_eq!(out.indices.len() / 3, 8);
        // 白色基础色亮度为 1：位移 = (1 - 0.5) * 0.2 = +0.1，沿 +Y。
        let moved: Vec<f32> = out.positions.chunks(3).map(|p| p[1]).collect();
        assert!(moved.iter().all(|&y| (y - 0.1).abs() < 1e-5), "{moved:?}");
        assert!(out.normals.chunks(3).all(|n| (n[1] - 1.).abs() < 1e-6));
        assert_eq!(out.groups, vec![[0, out.indices.len() as u32, 0]]);
    }

    #[test]
    fn group_slot_is_an_index_into_the_objects_materials_not_a_material_id() {
        // 两个分组：槽 0 是材质 10，槽 1 是材质 20。只有材质 20 开启置换。
        let mut g = plane(2);
        g.groups = vec![[0, 12, 0], [12, 12, 1]];
        let out = build(&g, &[(20, height(0.2, 1, [1.; 4]))], &[10, 20], 0).unwrap();
        // 槽 0 的 4 个三角形保持原样（12 个索引），槽 1 的 4 个细分成 16 个（48 个索引）。
        assert_eq!(out.indices.len() / 3, 4 + 16);
        // 回写的分组仍是槽号 0 / 1，不是材质编号 10 / 20。
        assert_eq!(out.groups[0][2], 0);
        assert_eq!(out.groups[1][2], 1);
        assert_eq!(out.groups[0][1], 12);
        assert_eq!(out.groups[1][1], 48);
        // 前 9 个顶点（槽 0 的原顶点）没有被推移。
        assert!(out.positions[..27].chunks(3).all(|p| p[1].abs() < 1e-6));
        // 槽 1 的细分顶点被推移 +0.1。
        assert!(
            out.positions[27..]
                .chunks(3)
                .all(|p| (p[1] - 0.1).abs() < 1e-5)
        );
        // 分组第三项是槽号：若把它当成材质编号写 10（槽 10 越界→主材质 0），就不会命中材质 10 的置换。
        let mut mis = g.clone();
        mis.groups = vec![[0, 12, 10], [12, 12, 20]];
        assert!(build(&mis, &[(10, height(0.2, 1, [1.; 4]))], &[10, 20], 0).is_none());
    }

    #[test]
    fn black_base_pushes_inward_and_zero_amplitude_is_identity() {
        let g = plane(1);
        let out = build(&g, &[(7, height(0.2, 0, [0., 0., 0., 1.]))], &[7], 0).unwrap();
        assert!(out.positions.chunks(3).all(|p| (p[1] + 0.1).abs() < 1e-5));
        assert!(build(&g, &[(7, height(0., 1, [1.; 4]))], &[7], 0).is_none());
        assert!(build(&g, &[], &[7], 0).is_none());
    }

    #[test]
    fn over_budget_is_rejected_not_truncated() {
        let g = plane(2);
        let err = shape(&g, &[(7, height(0.1, 2, [1.; 4]))], &[7], 0, 10)
            .unwrap_err()
            .to_string();
        assert!(err.contains("预算"), "{err}");
    }

    #[test]
    fn height_map_red_channel_drives_displacement() {
        let img = RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let g = plane(1);
        let mut h = height(0.4, 0, [0., 0., 0., 1.]);
        h.map = Some(Arc::new(img));
        let out = build(&g, &[(7, h)], &[7], 0).unwrap();
        // 高度图红通道为 1 → 位移 +0.2，压过黑色基础色。
        assert!(out.positions.chunks(3).all(|p| (p[1] - 0.2).abs() < 1e-5));
    }

    #[test]
    fn planar_projection_is_explicitly_unsupported() {
        let g = plane(1);
        let mut h = height(0.2, 1, [1.; 4]);
        h.planar = true;
        assert!(h.off());
        assert!(build(&g, &[(7, h)], &[7], 0).is_none());
    }

    #[test]
    fn relief_changes_geometry_normals_and_uses_image_rows() {
        let mut h = height(0.3, 2, [1.; 4]);
        h.map = Some(Arc::new(RgbaImage::from_fn(2, 2, |_, y| {
            image::Rgba([if y == 0 { 255 } else { 0 }, 0, 0, 255])
        })));
        let out = build(&plane(1), &[(7, h)], &[7], 0).unwrap();
        for (pos, uv) in out
            .positions
            .as_chunks::<3>()
            .0
            .iter()
            .zip(out.uvs.as_chunks::<2>().0)
        {
            if uv[1] == 0.25 {
                assert!(pos[1] < -0.14);
            }
            if uv[1] == 0.75 {
                assert!(pos[1] > 0.14);
            }
        }
        assert!(
            out.normals
                .as_chunks::<3>()
                .0
                .iter()
                .any(|n| n[2].abs() > 0.1)
        );
    }

    #[test]
    fn amplitude_only_change_reuses_the_refined_shape() {
        let g = plane(2);
        let a = height(0.1, 1, [1.; 4]);
        let b = height(0.2, 1, [1.; 4]);
        assert_eq!(a.topology(), b.topology());
        assert_ne!(a.key(), b.key());
        let s = shape(&g, &[(7, a.clone())], &[7], 0, MAX_GEOMETRY_TRIANGLES)
            .unwrap()
            .unwrap();
        let x = place(&s, &[(7, a.amplitude)]);
        let y = place(&s, &[(7, b.amplitude)]);
        assert_eq!(x.indices, y.indices);
        assert!((y.positions[1] - 2. * x.positions[1]).abs() < 1e-6);
        let mut c = a.clone();
        c.refine = 2;
        assert_ne!(a.topology(), c.topology());
        let mut d = a.clone();
        d.map = Some(Arc::new(RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([128, 128, 128, 255]),
        )));
        assert_ne!(a.topology(), d.topology());
    }
}
