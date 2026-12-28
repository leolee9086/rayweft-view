//! SketchUp 的面：外环与内洞三角化、前后材质、贴图坐标、平滑法线与隐藏过滤。
//!
//! 坐标保持英寸与原轴，根矩阵只由转换模块施加。三角形绕向以面法线一侧为正面
//! （逆时针）；背面批次翻转绕向并取反法线。
use std::collections::{HashMap, HashSet};
use std::iter::once;

use anyhow::Result;
use skpwright::{Entities, FaceId, FaceRef, MaterialId, Model, Side, VertexId};

use super::Part;

/// 把一个实体列表里的可见面三角化，按槽位合并成批次。
///
/// `inherited` 是实例路径上最近的材质，面自己没有的材质位继承它。
/// `slot(material, double)` 返回 `(材质, 是否双面)` 的输出槽位；双面表示背面
/// 也画同一材质。没有可见三角形的槽位不会调用它。
pub(super) fn build(
    model: &Model,
    owner: Entities,
    inherited: Option<MaterialId>,
    slot: &mut impl FnMut(Option<MaterialId>, bool) -> Result<usize>,
) -> Result<Vec<Part>> {
    let faces: Vec<FaceId> = model
        .faces(owner)
        .filter(|&id| model.face(id).is_some_and(|face| shown(model, &face)))
        .collect();
    if faces.is_empty() {
        return Ok(Vec::new());
    }
    let shading = Shading::new(model, owner, &faces);
    let mut output = Output::default();
    for (index, &id) in faces.iter().enumerate() {
        let Some(face) = model.face(id) else { continue };
        let Some(geometry) = Geometry::of(&face) else {
            continue;
        };
        let positions: Vec<[f32; 3]> = geometry
            .points
            .iter()
            .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
            .collect();
        if !positions.iter().flatten().all(|x| x.is_finite()) {
            continue;
        }
        let flat = geometry.normal.map(|x| x as f32);
        // 平滑法线只给位于平滑边上的角；其余角用平面法线。带平滑角的网格按
        // (顶点, 法线, 贴图坐标) 复用顶点，避免每个面各铺一份。
        let mut smoothed = false;
        let normals: Vec<[f32; 3]> = geometry
            .verts
            .iter()
            .map(|&vertex| match shading.normal(index, vertex) {
                Some(n) => {
                    smoothed = true;
                    n
                }
                None => flat,
            })
            .collect();

        let raw_front = face.front_material();
        let raw_back = face.back_material();
        let front = raw_front.or(inherited);
        let back = raw_back.or(inherited);
        // 单面批次交给双面材质渲染；只有两侧都显式上了不同材质才拆成两套单面
        // 三角形，避免共面的双份几何让相交结果不稳定。
        let mut plan = [(Side::Front, front), (Side::Back, back)];
        let sides = if raw_front.is_none() && raw_back.is_some() {
            plan[0] = (Side::Back, back);
            1
        } else if raw_front.is_some() && raw_back.is_some() && front != back {
            2
        } else {
            1
        };
        let double = sides == 1;
        for &(side, material) in &plan[..sides] {
            let map = material.and_then(|m| model.uv_map(id, side, m));
            let (part, seen) = output.part(slot(material, double)?);
            let n = geometry.points.len();
            if part.indices.len() + geometry.triangles.len() > u32::MAX as usize {
                anyhow::bail!("SketchUp 网格索引超过 32 位上限");
            }
            let reverse = side == Side::Back;
            let sign = if reverse { -1.0f32 } else { 1.0 };
            let corner_normals: Vec<[f32; 3]> = normals
                .iter()
                .map(|v| [v[0] * sign, v[1] * sign, v[2] * sign])
                .collect();
            let corner_uv: Vec<[f32; 2]> = match &map {
                Some(map) => geometry
                    .points
                    .iter()
                    .map(|p| {
                        let [u, v] = map.apply(*p);
                        // uv_map 是 COLLADA 约定（V 向上），RWAS 按图片行序（V 向下）。
                        [finite(u), finite(1.0 - v)]
                    })
                    .collect(),
                None => vec![[0.0, 0.0]; n],
            };
            let mapped: Vec<u32> = if smoothed {
                let mut mapped = Vec::with_capacity(n);
                for i in 0..n {
                    let key = Corner {
                        vertex: geometry.verts[i],
                        normal: corner_normals[i].map(f32::to_bits),
                        uv: corner_uv[i].map(f32::to_bits),
                    };
                    let at = match seen.get(&key) {
                        Some(&at) => at,
                        None => {
                            if part.positions.len() >= u32::MAX as usize {
                                anyhow::bail!("SketchUp 网格顶点超过 32 位上限");
                            }
                            let at = part.positions.len() as u32;
                            part.positions.push(positions[i]);
                            part.normals.push(corner_normals[i]);
                            part.uv.push(corner_uv[i]);
                            seen.insert(key, at);
                            at
                        }
                    };
                    mapped.push(at);
                }
                mapped
            } else {
                if part.positions.len() + n > u32::MAX as usize {
                    anyhow::bail!("SketchUp 网格顶点超过 32 位上限");
                }
                let base = part.positions.len() as u32;
                part.positions.extend_from_slice(&positions);
                part.normals.extend_from_slice(&corner_normals);
                part.uv.extend_from_slice(&corner_uv);
                (0..n as u32).map(|i| base + i).collect()
            };
            for t in geometry.triangles.as_chunks::<3>().0 {
                let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
                if reverse {
                    part.indices.extend([mapped[a], mapped[c], mapped[b]]);
                } else {
                    part.indices.extend([mapped[a], mapped[b], mapped[c]]);
                }
            }
        }
    }
    Ok(output.parts)
}

/// 面本身隐藏、或所在图层不显示时不进入网格；活动图层始终显示。
fn shown(model: &Model, face: &FaceRef<'_>) -> bool {
    if face.hidden() {
        return false;
    }
    let layer = face.layer();
    layer == model.active_layer() || model.layer(layer).is_none_or(|l| l.visible())
}

/// 平滑网格可复用的角：同一顶点、法线与贴图坐标才合并。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Corner {
    vertex: VertexId,
    normal: [u32; 3],
    uv: [u32; 2],
}

/// 按槽位合并的输出批次；同一槽位的面共享一个 `Part`。
#[derive(Default)]
struct Output {
    parts: Vec<Part>,
    by_slot: HashMap<usize, usize>,
    /// 与 `parts` 对齐的已发顶点，只有平滑网格的批次会用到。
    seen: Vec<HashMap<Corner, u32>>,
}

impl Output {
    fn part(&mut self, slot: usize) -> (&mut Part, &mut HashMap<Corner, u32>) {
        let at = *self.by_slot.entry(slot).or_insert_with(|| {
            self.parts.push(Part {
                slot,
                positions: Vec::new(),
                normals: Vec::new(),
                uv: Vec::new(),
                indices: Vec::new(),
            });
            self.seen.push(HashMap::new());
            self.parts.len() - 1
        });
        (&mut self.parts[at], &mut self.seen[at])
    }
}

/// 一个面的三角化结果：环点与绕法线逆时针的三角形索引。
struct Geometry {
    /// 外环在前、各内洞依次在后的环点，英寸。
    points: Vec<[f64; 3]>,
    /// 与 `points` 对齐的顶点句柄。
    verts: Vec<VertexId>,
    /// 单位面法线。
    normal: [f64; 3],
    /// 以 `points` 为下标、绕法线逆时针的三角形。
    triangles: Vec<u32>,
}

impl Geometry {
    /// 三角化一个面；没有可用三角形时返回 `None`。
    fn of(face: &FaceRef<'_>) -> Option<Geometry> {
        let outer = face.outer();
        if outer.len() < 3 {
            return None;
        }
        let mut points: Vec<[f64; 3]> = Vec::new();
        let mut verts: Vec<VertexId> = Vec::new();
        let mut holes: Vec<usize> = Vec::new();
        // 外环必须完整可用；坏的内洞跳过，不连累整个面。
        for (n, ring) in once(outer).chain(face.holes()).enumerate() {
            let start = points.len();
            if ring.len() >= 3 {
                points.extend(ring.points());
                verts.extend(ring.vertices());
            }
            if points.len() == start || !points[start..].iter().flatten().all(|x| x.is_finite()) {
                if n == 0 {
                    return None;
                }
                points.truncate(start);
                verts.truncate(start);
                continue;
            }
            if n > 0 {
                holes.push(start);
            }
        }
        if points.len() < 3 {
            return None;
        }
        let normal = face_normal(face)?;
        let (u, v) = frame(normal);
        let flat: Vec<f64> = points
            .iter()
            .flat_map(|p| [dot(*p, u), dot(*p, v)])
            .collect();
        // 无洞的凸环（三角形、常见四边形）直接扇形三角化，不走 earcut。
        let fast = if holes.is_empty() {
            fan(&flat, points.len())
        } else {
            None
        };
        let indices = fast.or_else(|| earcutr::earcut(&flat, &holes, 2).ok())?;
        let mut triangles = Vec::with_capacity(indices.len());
        for t in indices.as_chunks::<3>().0 {
            let (a, b, c) = (t[0], t[1], t[2]);
            if a >= points.len() || b >= points.len() || c >= points.len() {
                continue;
            }
            let area = (flat[2 * b] - flat[2 * a]) * (flat[2 * c + 1] - flat[2 * a + 1])
                - (flat[2 * b + 1] - flat[2 * a + 1]) * (flat[2 * c] - flat[2 * a]);
            // 统一成绕法线逆时针（正面）；退化三角形丢弃。
            if area > 0.0 {
                triangles.extend([a as u32, b as u32, c as u32]);
            } else if area < 0.0 {
                triangles.extend([a as u32, c as u32, b as u32]);
            }
        }
        (!triangles.is_empty()).then_some(Geometry {
            points,
            verts,
            normal,
            triangles,
        })
    }
}

/// 无洞凸环的扇形三角化；不凸或退化时返回 `None`，交给 earcut。
fn fan(flat: &[f64], n: usize) -> Option<Vec<usize>> {
    let mut turn = 0.0f64;
    for i in 0..n {
        let a = 2 * i;
        let b = 2 * ((i + 1) % n);
        let c = 2 * ((i + 2) % n);
        let cross = (flat[b] - flat[a]) * (flat[c + 1] - flat[b + 1])
            - (flat[b + 1] - flat[a + 1]) * (flat[c] - flat[b]);
        if cross != 0.0 {
            if turn == 0.0 {
                turn = cross;
            } else if (cross > 0.0) != (turn > 0.0) {
                return None;
            }
        }
    }
    if turn == 0.0 {
        return None;
    }
    let mut triangles = Vec::with_capacity(3 * (n - 2));
    for i in 1..n - 1 {
        triangles.extend([0, i, i + 1]);
    }
    Some(triangles)
}

/// 平滑法线：沿 smooth 边（SketchUp 的平滑标志）在顶点处合并相邻面的法线。
struct Shading {
    /// 每个面里位于平滑边端点上的角：顶点与合并后的单位法线。
    corners: Vec<Vec<(VertexId, [f32; 3])>>,
}

impl Shading {
    /// 为 `faces` 预先算好平滑角；没有平滑边时几乎不花时间。
    fn new(model: &Model, owner: Entities, faces: &[FaceId]) -> Shading {
        let mut corners = vec![Vec::new(); faces.len()];
        // 平滑边及其两端；没有平滑边时无需建邻接。
        let mut around: HashMap<VertexId, Vec<VertexId>> = HashMap::new();
        let mut smooth: HashSet<(VertexId, VertexId)> = HashSet::new();
        for id in model.edges(owner) {
            let Some(edge) = model.edge(id) else { continue };
            if !edge.smooth() {
                continue;
            }
            let [a, b] = edge.ends();
            if smooth.insert(ordered(a, b)) {
                around.entry(a).or_default().push(b);
                around.entry(b).or_default().push(a);
            }
        }
        if smooth.is_empty() {
            return Shading { corners };
        }
        // 每条平滑边两侧的面（只看可见面）。
        let mut beside: HashMap<(VertexId, VertexId), Vec<u32>> = HashMap::new();
        for (index, &id) in faces.iter().enumerate() {
            let Some(face) = model.face(id) else { continue };
            for ring in once(face.outer()).chain(face.holes()) {
                let ring: Vec<VertexId> = ring.vertices().collect();
                for i in 0..ring.len() {
                    let key = ordered(ring[i], ring[(i + 1) % ring.len()]);
                    if smooth.contains(&key) {
                        let list = beside.entry(key).or_default();
                        if !list.contains(&(index as u32)) {
                            list.push(index as u32);
                        }
                    }
                }
            }
        }
        // 每个顶点：相邻面沿平滑边连通成组，组内按角加权平均法线。
        for (&vertex, neighbours) in &around {
            let mut fan: Vec<u32> = Vec::new();
            for &other in neighbours {
                for &f in beside.get(&ordered(vertex, other)).into_iter().flatten() {
                    if !fan.contains(&f) {
                        fan.push(f);
                    }
                }
            }
            if fan.is_empty() {
                continue;
            }
            let mut parent: Vec<usize> = (0..fan.len()).collect();
            for &other in neighbours {
                let Some(list) = beside.get(&ordered(vertex, other)) else {
                    continue;
                };
                let Some(&first) = list.first() else { continue };
                let Some(a) = fan.iter().position(|&f| f == first) else {
                    continue;
                };
                for &f in list {
                    if let Some(b) = fan.iter().position(|&g| g == f) {
                        union(&mut parent, a, b);
                    }
                }
            }
            let mut sums: Vec<[f64; 3]> = vec![[0.0; 3]; fan.len()];
            for (i, &f) in fan.iter().enumerate() {
                let Some(face) = model.face(faces[f as usize]) else {
                    continue;
                };
                let Some(n) = face_normal(&face) else {
                    continue;
                };
                let weight = corner_angle(model, &face, vertex);
                if weight > 0.0 {
                    let root = find(&mut parent, i);
                    for k in 0..3 {
                        sums[root][k] += n[k] * weight;
                    }
                }
            }
            for (i, &f) in fan.iter().enumerate() {
                let sum = sums[find(&mut parent, i)];
                let len = length(sum);
                if len > 0.0 && len.is_finite() {
                    let unit = [sum[0] / len, sum[1] / len, sum[2] / len];
                    corners[f as usize]
                        .push((vertex, [unit[0] as f32, unit[1] as f32, unit[2] as f32]));
                }
            }
        }
        Shading { corners }
    }

    /// 面 `face`（在 `faces` 里的下标）在顶点处的平滑法线；不在平滑边上时为 `None`。
    fn normal(&self, face: usize, vertex: VertexId) -> Option<[f32; 3]> {
        self.corners[face]
            .iter()
            .find(|(v, _)| *v == vertex)
            .map(|&(_, n)| n)
    }
}

/// 面在顶点处的内角（外环与内洞之和），作为平滑法线的权重。
fn corner_angle(model: &Model, face: &FaceRef<'_>, vertex: VertexId) -> f64 {
    let mut total = 0.0;
    for ring in once(face.outer()).chain(face.holes()) {
        let ring: Vec<VertexId> = ring.vertices().collect();
        let n = ring.len();
        for i in 0..n {
            if ring[i] != vertex {
                continue;
            }
            let (Some(cur), Some(prev), Some(next)) = (
                model.point(vertex),
                model.point(ring[(i + n - 1) % n]),
                model.point(ring[(i + 1) % n]),
            ) else {
                continue;
            };
            let a = sub(prev, cur);
            let b = sub(next, cur);
            let (la, lb) = (length(a), length(b));
            if la > 0.0 && lb > 0.0 {
                total += (dot(a, b) / (la * lb)).clamp(-1.0, 1.0).acos();
            }
        }
    }
    total
}

fn find(parent: &mut [usize], i: usize) -> usize {
    let mut i = i;
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let (a, b) = (find(parent, a), find(parent, b));
    if a != b {
        parent[a] = b;
    }
}

fn ordered(a: VertexId, b: VertexId) -> (VertexId, VertexId) {
    if a <= b { (a, b) } else { (b, a) }
}

/// 单位面法线：优先用面自带法线，退化时由外环重算。
fn face_normal(face: &FaceRef<'_>) -> Option<[f64; 3]> {
    let n = face.normal();
    let len = length(n);
    if len.is_finite() && len > 1e-12 {
        return Some([n[0] / len, n[1] / len, n[2] / len]);
    }
    let points: Vec<[f64; 3]> = face.outer().points().collect();
    let mut sum = [0.0; 3];
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        sum[0] += (a[1] - b[1]) * (a[2] + b[2]);
        sum[1] += (a[2] - b[2]) * (a[0] + b[0]);
        sum[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let len = length(sum);
    (len.is_finite() && len > 1e-20).then(|| [sum[0] / len, sum[1] / len, sum[2] / len])
}

/// 面内正交基：与格式的贴图坐标系同向，`(u, v, n)` 右手，所以 `(u, v)` 上逆时针
/// 即绕法线逆时针（正面）。
fn frame(n: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let v = if n[2].abs() > 1.0 - 1e-9 {
        [0.0, 1.0, 0.0]
    } else {
        let raw = [-n[2] * n[0], -n[2] * n[1], 1.0 - n[2] * n[2]];
        let len = length(raw);
        [raw[0] / len, raw[1] / len, raw[2] / len]
    };
    (cross(v, n), v)
}

fn finite(x: f64) -> f32 {
    let y = x as f32;
    if y.is_finite() { y } else { 0.0 }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
#[path = "../../tests/unit/skp_faces.rs"]
mod tests;
