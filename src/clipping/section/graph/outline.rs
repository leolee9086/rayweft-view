//! 只在同一实例的同一切平面上认轮廓。先缝合相互唯一的近端，再切开 T 接和交叉，
//! 按每条有向边左手边的面行走。开放尾线不作封口；不同环的奇偶和裁窗仍由上层统一处理。
use super::{Graph, Limit, Paths, Point, Segment};
use glam::{DVec2, DVec3};
use i_overlay::{core::fill_rule::FillRule, float::clip::FloatClip, string::clip::ClipRule};
use std::collections::{HashMap, HashSet};

pub(super) fn recover(graph: Graph, project: impl Fn(DVec3) -> Point, limits: &[Limit]) -> Paths {
    let points: Vec<_> = graph.vertices.iter().copied().map(project).collect();
    let mut lines: Vec<_> = graph
        .links
        .iter()
        .enumerate()
        .flat_map(|(a, links)| {
            links
                .iter()
                .copied()
                .filter(move |&b| b > a)
                .map(move |b| [a, b])
        })
        .map(|edge| edge.map(|i| points[i]))
        .collect();
    stitch(&graph, &points, &mut lines);
    // 空面取外部：保留全部线，只借用现有布尔库的定点求交与重合边切分。
    let paths = Segments(&lines);
    let split = paths.clip_by_as::<i64>(
        &Vec::<Point>::new(),
        FillRule::EvenOdd,
        ClipRule {
            invert: true,
            boundary_included: false,
        },
    );
    let mut net = Network::default();
    for chain in split {
        for pair in chain.windows(2) {
            net.edge(pair[0], pair[1]);
        }
    }
    net.faces(limits)
}

// 布尔库按路径切片遍历；保持两点段连续，不为每条线单独分配 Vec。
struct Segments<'a>(&'a [Segment]);
impl i_overlay::i_shape::source::float::resource::ShapeResource<Point> for Segments<'_> {
    type ResourceIter<'a>
        = std::iter::Map<std::slice::Iter<'a, Segment>, fn(&Segment) -> &[Point]>
    where
        Self: 'a;
    fn iter_paths(&self) -> Self::ResourceIter<'_> {
        self.0.iter().map(|s| &s[..])
    }
}

// 缝宽不超过可见跨距的万分之一，建筑尺度最多 0.25 mm。只加短线，绝不挪动已有边。
// 同一格可能刚好是这条缝自己的两端。保留两项，第三项起才标记拥挤；
// 每个断头最多看九格，每格最多比较两次，不让密集端点退化为两两比较。
fn stitch(graph: &Graph, points: &[Point], lines: &mut Vec<Segment>) {
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = -lo;
    let mut ends = Vec::new();
    for (i, links) in graph
        .links
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.is_empty())
    {
        let p = DVec2::from(points[i]);
        lo = lo.min(p);
        hi = hi.max(p);
        if links.len() == 1 {
            ends.push(i);
        }
    }
    let gap = ((hi - lo).max_element() * 1e-4).min(0.00025);
    if gap <= 0. || ends.len() < 2 {
        return;
    }
    let cell = |i: usize| ((DVec2::from(points[i]) - lo) / gap).floor().as_i64vec2();
    let mut grid = HashMap::new();
    for &i in &ends {
        let slot = grid.entry(cell(i)).or_insert(Some([None; 2]));
        match slot {
            Some([first @ None, _]) => *first = Some(i),
            Some([_, second @ None]) => *second = Some(i),
            _ => *slot = None,
        }
    }
    let neighbor = |i: usize| -> Option<usize> {
        let key = cell(i);
        let mut found = None;
        for x in -1..=1 {
            for y in -1..=1 {
                let here = glam::I64Vec2::new(key.x.saturating_add(x), key.y.saturating_add(y));
                let Some(&entry) = grid.get(&here) else {
                    continue;
                };
                for j in entry?.into_iter().flatten() {
                    if i == j || graph.links[i][0] == j {
                        continue;
                    }
                    if DVec2::from(points[i]).distance(points[j].into()) <= gap {
                        if found.is_some() {
                            return None;
                        }
                        found = Some(j);
                    }
                }
            }
        }
        found
    };
    for i in ends {
        if let Some(j) = neighbor(i)
            && i < j
            && neighbor(j) == Some(i)
            && points[i] != points[j]
        {
            lines.push([points[i], points[j]]);
        }
    }
}

#[derive(Default)]
struct Network {
    ids: HashMap<[u64; 2], usize>,
    vertices: Vec<DVec2>,
    // 两条相反的半边占相邻编号，异或 1 就是反向。
    neighbors: Vec<Vec<usize>>,
    to: Vec<usize>,
    seen: HashSet<[usize; 2]>,
}

impl Network {
    fn vertex(&mut self, p: Point) -> usize {
        let key = p.map(|x| if x == 0. { 0 } else { x.to_bits() });
        *self.ids.entry(key).or_insert_with(|| {
            self.vertices.push(p.into());
            self.neighbors.push(Vec::new());
            self.vertices.len() - 1
        })
    }

    fn edge(&mut self, p: Point, q: Point) {
        let [a, b] = [p, q].map(|v| self.vertex(v));
        if a == b || !self.seen.insert([a.min(b), a.max(b)]) {
            return;
        }
        self.neighbors[a].push(self.to.len());
        self.neighbors[b].push(self.to.len() + 1);
        self.to.extend([b, a]);
    }

    fn faces(mut self, limits: &[Limit]) -> Paths {
        let mut out = Paths::default();
        let mut next = vec![0; self.to.len()];
        for (i, fan) in self.neighbors.iter_mut().enumerate() {
            out.branches += usize::from(fan.len() > 2);
            if fan.len() > 2 {
                let angle = |&e: &usize| (self.vertices[self.to[e]] - self.vertices[i]).to_angle();
                fan.sort_unstable_by(|a, b| angle(a).total_cmp(&angle(b)));
            }
            for (&before, &after) in fan.iter().zip(fan.iter().cycle().skip(1)) {
                next[after ^ 1] = before;
            }
        }
        // 顺着每个面绕行。两侧回到同一面的边是桥，即使在环内或连接两个环也不能造面。
        let mut face = vec![usize::MAX; self.to.len()];
        let at = |e: usize| self.vertices[self.to[e]];
        // 一次游走可能包含几个环（孔与外环点接或由支线相连）。遇到重复顶点立刻
        // 取出该简单环；反向双边只占两个顶点。只计正向一次，让孔和岛继续服从奇偶。
        let mut pos = vec![None; self.vertices.len()];
        let mut stack: Vec<usize> = Vec::new();
        for start in 0..next.len() {
            if face[start] != usize::MAX {
                continue;
            }
            let mut e = start;
            let src = self.to[start ^ 1];
            pos[src] = Some(0);
            stack.push(src);
            while face[e] == usize::MAX {
                face[e] = start;
                let v = self.to[e];
                if let Some(k) = pos[v] {
                    let ring = &stack[k..];
                    let origin = self.vertices[v];
                    let area = ring
                        .windows(2)
                        .map(|pair| {
                            (self.vertices[pair[0]] - origin)
                                .perp_dot(self.vertices[pair[1]] - origin)
                        })
                        .sum::<f64>();
                    if area > 0. {
                        out.loops
                            .push(ring.iter().map(|&i| self.vertices[i].to_array()).collect());
                    }
                    for removed in stack.drain(k + 1..) {
                        pos[removed] = None;
                    }
                } else {
                    pos[v] = Some(stack.len());
                    stack.push(v);
                }
                e = next[e];
            }
            stack.clear();
            pos[src] = None;
        }
        for e in (0..next.len()).step_by(2) {
            if face[e] != face[e ^ 1] {
                continue;
            }
            let segment = [at(e).to_array(), at(e ^ 1).to_array()];
            if let Some(s) = limits.iter().try_fold(segment, |s, l| l.segment(s))
                && s[0] != s[1]
            {
                out.lines.push(s);
            }
        }
        out
    }
}
