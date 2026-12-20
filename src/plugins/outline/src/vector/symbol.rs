//! 消隐后的图块笔画。长度、容差和邻域都在同一张图纸上度量，绝不用世界米数
//! 或视口分块当 LOD。投影端点相接才允许合并，永远不跨越消隐产生的空区间。
use super::{Occluders, Point, SCALE};
use glam::DVec2;
use std::collections::HashMap;

pub(super) const PEN: f64 = 1.5;
const GRID: f64 = 10000.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Role {
    Crease,
    Occlusion,
    Contour,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Stroke {
    pub ends: [Point; 2],
    pub width: f64,
    role: Role,
}

fn pos([x, y]: Point) -> DVec2 {
    DVec2::new(x as f64, y as f64) / GRID
}

impl Stroke {
    pub fn new(a: Point, b: Point, role: Role) -> Self {
        Self {
            ends: [a.min(b), a.max(b)],
            width: PEN,
            role,
        }
    }

    fn geometry(&self) -> (DVec2, DVec2) {
        let [a, b] = self.ends.map(pos);
        (a, b - a)
    }
}

// 先消除完全共线的相接或重叠区间。这一步也把切碎的长边还原为可靠的长度。
pub(super) fn merge(strokes: &mut Vec<Stroke>) {
    let line = |[[a, b], [c, d]]: [Point; 2]| {
        let (x, y) = (c - a, d - b);
        let (mut m, mut n) = (x, y.abs());
        while n != 0 {
            (m, n) = (n, m % n);
        }
        let (x, y) = (x / m, y / m);
        (x, y, x * b - y * a)
    };
    strokes.sort_unstable_by_key(|s| (line(s.ends), s.ends));
    strokes.dedup_by(|next, last| {
        if next.ends[0] <= last.ends[1] && line(next.ends) == line(last.ends) {
            last.ends[1] = last.ends[1].max(next.ends[1]);
            last.role = last.role.max(next.role);
            true
        } else {
            false
        }
    });
}

// 轴测旋转与四位小数量化会让原本相接的碎段落到不同直线键。仅在度为二、
// 同语义的链内拟合；用整段到弦的最大误差约束，避免逐点贪心把圆弧拉直。
#[derive(Default)]
struct Join {
    links: [usize; 2],
    degree: usize,
}

fn simplify(path: &[Point], role: Role, out: &mut Vec<Stroke>) {
    // 极小锯齿路径可能每次只分出一个点，限制分治深度而非丢掉剩余顶点。
    let mut todo = vec![(path, 0)];
    while let Some((chain, level)) = todo.pop() {
        if level == 32 {
            out.extend(chain.windows(2).map(|ab| Stroke::new(ab[0], ab[1], role)));
            continue;
        }
        let first = chain[0];
        let last = chain[chain.len() - 1];
        if chain.len() > 2 {
            let a = pos(first);
            let delta = pos(last) - a;
            let len2 = delta.length_squared();
            let mut max = 0.;
            let mut at = chain.len() / 2;
            for (i, &p) in chain.iter().enumerate().take(chain.len() - 1).skip(1) {
                let r = pos(p) - a;
                let t = if len2 == 0. {
                    0.
                } else {
                    (r.dot(delta) / len2).clamp(0., 1.)
                };
                let error = (r - t * delta).length_squared();
                if error > max {
                    max = error;
                    at = i;
                }
            }
            // 仅用线宽的很小一部分修复量化锯齿，转折处按最大误差分段。
            if max > (PEN / 64.).powi(2) || first == last {
                todo.push((&chain[at..], level + 1));
                todo.push((&chain[..=at], level + 1));
                continue;
            }
        }
        out.push(Stroke::new(first, last, role));
    }
}

fn chains(strokes: &mut Vec<Stroke>) {
    let mut joins = HashMap::<Point, Join>::new();
    for (i, s) in strokes.iter().enumerate() {
        for p in s.ends {
            let entry = joins.entry(p).or_default();
            if entry.degree < 2 {
                entry.links[entry.degree] = i;
            }
            entry.degree += 1;
        }
    }
    let mut used = vec![false; strokes.len()];
    let mut out = Vec::new();
    let mut path = Vec::new();
    for (start, s) in strokes.iter().enumerate() {
        if used[start] {
            continue;
        }
        used[start] = true;
        path.clear();
        path.extend(s.ends);
        // 从两端向外走，途中遇到分叉、角色改变或已用的边就停。
        for _ in 0..2 {
            let mut i = start;
            loop {
                let p = *path.last().unwrap();
                let join = &joins[&p];
                if join.degree != 2 {
                    break;
                }
                let [u, v] = join.links;
                i = if u == i { v } else { u };
                if used[i] || strokes[i].role != s.role {
                    break;
                }
                used[i] = true;
                let [a, b] = strokes[i].ends;
                path.push(if a == p { b } else { a });
            }
            path.reverse();
        }
        let begin = out.len();
        let closed = path[0] == *path.last().unwrap();
        let raw = || path.windows(2).map(|ab| Stroke::new(ab[0], ab[1], s.role));
        if path.len() == 2 || (closed && path.len() <= 5) {
            out.extend(raw());
            continue;
        }
        simplify(&path, s.role, &mut out);
        if closed && out.len() - begin < 3 {
            out.truncate(begin);
            out.extend(raw());
        }
    }
    *strokes = out;
}

// 空间桶只加速找邻居，不作取舍；权重按到分量中心的真实距离算。
// 对圆盘核 (1-r²/R²)² 积分为 πR²/3。每段按线长×笔宽分配墨量，
// 再剔除分量自己的贡献，避免独立的小件因为自身线密度大而消失。
const RADIUS: f64 = PEN * 8.;
struct Sample {
    pos: DVec2,
    mass: f64,
    stroke: usize,
}
type Grid = HashMap<[i32; 2], Vec<Sample>>;

fn cell(p: DVec2) -> [i32; 2] {
    (p / RADIUS).floor().as_ivec2().to_array()
}

fn density(strokes: &[Stroke]) -> Grid {
    let mut ink = Grid::new();
    let area = std::f64::consts::PI * RADIUS * RADIUS / 3.;
    for (stroke, s) in strokes.iter().enumerate() {
        let (a, v) = s.geometry();
        let len = v.length();
        let n = (len / (RADIUS * 0.4)).ceil() as usize;
        let mass = len * PEN / (n as f64 * area);
        for i in 0..n {
            let pos = a + v * ((i as f64 + 0.5) / n as f64);
            ink.entry(cell(pos))
                .or_default()
                .push(Sample { pos, mass, stroke });
        }
    }
    ink
}

fn pressure(ink: &Grid, p: DVec2, labels: &[usize], group: usize) -> f64 {
    let [x, y] = cell(p);
    let mut load = 0.;
    // 先找本桶，达到饱和值即可停止，不在密集阵列里枚举所有线对。
    for [a, b] in [
        [0, 0],
        [0, 1],
        [0, -1],
        [1, 0],
        [-1, 0],
        [1, 1],
        [1, -1],
        [-1, 1],
        [-1, -1],
    ] {
        let Some(samples) = ink.get(&[x + a, y + b]) else {
            continue;
        };
        for s in samples {
            if labels[s.stroke] == group {
                continue;
            }
            let d = s.pos.distance_squared(p) / (RADIUS * RADIUS);
            if d < 1. {
                load += s.mass * (1. - d).powi(2);
                if load >= 0.32 {
                    return 1.;
                }
            }
        }
    }
    ((load - 0.10) / 0.22).clamp(0., 1.)
}

// 每个可见连通分量只作一次取舍。闭合孔、细长杆和角点不能按单边长度删去一半。
// 与主轮廓不连通的遮挡碎段才按自身跨度与周围留白定级。
fn detail(strokes: &mut Vec<Stroke>) {
    let ink = density(strokes);
    let mut min = DVec2::splat(f64::INFINITY);
    let mut max = -min;
    let mut adjacent = HashMap::<Point, Vec<usize>>::new();
    for (i, s) in strokes.iter().enumerate() {
        for p in s.ends {
            min = min.min(pos(p));
            max = max.max(pos(p));
            adjacent.entry(p).or_default().push(i);
        }
    }
    let mut group = Vec::new();
    let mut labels = vec![usize::MAX; strokes.len()];
    for start in 0..strokes.len() {
        if labels[start] != usize::MAX {
            continue;
        }
        group.clear();
        group.push(start);
        labels[start] = start;
        let mut lo = DVec2::splat(f64::INFINITY);
        let mut hi = -lo;
        let mut role = Role::Crease;
        let mut cursor = 0;
        while cursor < group.len() {
            let s = strokes[group[cursor]];
            role = role.max(s.role);
            for p in s.ends {
                lo = lo.min(pos(p));
                hi = hi.max(pos(p));
                if let Some(others) = adjacent.remove(&p) {
                    for i in others {
                        if labels[i] == usize::MAX {
                            labels[i] = start;
                            group.push(i);
                        }
                    }
                }
            }
            cursor += 1;
        }
        let span = (hi - lo).max_element() / PEN;
        // 保护整张图的四个极值、大轮廓和连续细杆，包括组成它们的全部转角。
        if span >= 6. || lo.cmpeq(min).any() || hi.cmpeq(max).any() {
            continue;
        }
        let pressure = pressure(&ink, (lo + hi) * 0.5, &labels, start);
        let weight = match role {
            Role::Contour => 1.35,
            Role::Occlusion => 1.1,
            Role::Crease => 1.,
        };
        // 干净面上的孤立小件以完整线宽表达。拥挤区先收细，再整体略去无可读空隙
        // 的小分量。压力还由跨度衰减，避免在 6 倍线宽处产生突变。
        let width = if pressure == 0. {
            PEN
        } else if span * weight < 2.6 * pressure {
            0.
        } else {
            PEN * (1. - 0.68 * pressure * (1. - span / 6.))
        };
        for &i in &group {
            strokes[i].width = width;
        }
    }
    strokes.retain(|s| s.width > 0.);
}

pub(super) fn resolve(strokes: &mut Vec<Stroke>, depth: &Occluders) {
    merge(strokes);
    for s in strokes.iter_mut().filter(|s| s.role == Role::Contour) {
        let (a, v) = s.geometry();
        // 探针远小于笔宽，只区分两侧都有投影的前后遮挡和一侧为空的轮廓。
        let delta = v.normalize().perp() * (PEN * 0.01);
        if depth.backed((a + v * 0.5) / SCALE, delta / SCALE) {
            s.role = Role::Occlusion;
        }
    }
    chains(strokes);
    detail(strokes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(a: [i64; 2], b: [i64; 2]) -> Stroke {
        Stroke::new(a.map(|v| v * 10000), b.map(|v| v * 10000), Role::Contour)
    }

    #[test]
    fn joins_quantized_chains_but_not_occluded_gaps_or_branches() {
        let mut lines = Vec::new();
        for i in 0..100 {
            if i == 53 {
                continue;
            }
            let xy = |i: i64| [10000 * i, 5774 * i + i % 2];
            lines.push(Stroke::new(xy(i), xy(i + 1), Role::Occlusion));
        }
        chains(&mut lines);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].ends[1][0], 530000);
        assert_eq!(lines[1].ends[0][0], 540000);
        let mut tee = vec![
            segment([0, 0], [1, 0]),
            segment([1, 0], [2, 0]),
            segment([1, 0], [1, 2]),
        ];
        chains(&mut tee);
        assert_eq!(tee.len(), 3);
    }

    #[test]
    fn isolated_hardware_survives_and_repeated_tiny_rims_are_atomic() {
        let mut lines = vec![
            segment([-80, -80], [-80, 80]),
            segment([100, -80], [100, 80]),
        ];
        let mut ring = |x, y| {
            let p = [[x, y], [x + 1, y], [x + 1, y + 1], [x, y + 1]];
            for i in 0..4 {
                lines.push(segment(p[i], p[(i + 1) % 4]));
            }
        };
        for i in -8..=8 {
            for j in -8..=8 {
                ring(i * 3, j * 3);
            }
        }
        ring(70, 20);
        detail(&mut lines);
        assert!(lines.len() < 17 * 17, "密集孔没有收敛: {}", lines.len());
        let clean = lines
            .iter()
            .filter(|s| s.ends[0][0] == 700000 || s.ends[0][0] == 710000);
        assert_eq!(clean.filter(|s| s.width == PEN).count(), 4);
        let mut degree = HashMap::<Point, usize>::new();
        for s in &lines[2..] {
            for p in s.ends {
                *degree.entry(p).or_default() += 1;
            }
        }
        assert!(degree.values().all(|&d| d == 2));
    }

    #[test]
    fn geometry_separates_exposed_outline_and_occlusion_on_a_flat_panel() {
        let points = [
            glam::DVec3::new(-0.5, -0.5, 0.),
            glam::DVec3::new(0.5, -0.5, 0.),
            glam::DVec3::new(-0.5, 0.5, 0.),
        ];
        let faces = [[0, 1, 2]];
        let depth = Occluders::new(&points, &faces);
        let mut strokes = vec![
            segment([-240, -100], [-240, 0]),
            segment([-80, -40], [-80, 0]),
        ];
        resolve(&mut strokes, &depth);
        assert_eq!(strokes.len(), 2);
        for s in strokes {
            assert_eq!(
                s.role,
                if s.ends[0][0] == -2400000 {
                    Role::Contour
                } else {
                    Role::Occlusion
                }
            );
        }
    }

    #[test]
    fn moving_a_periodic_field_across_buckets_never_selects_a_sub_lattice() {
        for shift in [0, 1, 2, 5, 8, 11] {
            let mut lines = Vec::new();
            for i in -8..=8 {
                for j in -8..=8 {
                    let (x, y) = (i * 6 + shift, j * 6);
                    let corners = [
                        [x - 1, y - 1],
                        [x + 1, y - 1],
                        [x + 1, y + 1],
                        [x - 1, y + 1],
                    ];
                    for k in 0..4 {
                        lines.push(segment(corners[k], corners[(k + 1) % 4]));
                    }
                }
            }
            detail(&mut lines);
            assert!(!lines.is_empty());
            for s in lines {
                let [x, y] = s.ends[0];
                assert!(
                    (x - shift * 10000).abs() > 300000 || y.abs() > 300000,
                    "{shift} {s:?}"
                );
            }
        }
    }
}
