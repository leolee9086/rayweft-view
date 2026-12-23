//! 端点按网格局部的精确空间位置拼接，不按顶点号或屏幕距离焊接。
//! 同一条边即使在 UV 缝两侧分属不同图元，也由切分器的对称重心产生同一点。
use super::{Point, Segment, plane::Limit};
use glam::DVec3;
use std::collections::{HashMap, HashSet};

type Key = [u64; 3];
fn key(p: DVec3) -> Key {
    p.to_array().map(|x| if x == 0. { 0 } else { x.to_bits() })
}

#[derive(Default)]
pub(super) struct Graph {
    slots: HashMap<Key, usize>,
    vertices: Vec<DVec3>,
    links: Vec<Vec<usize>>,
    edges: HashSet<[usize; 2]>,
    // 原边两侧必须确实有面落在不同半空间。只碰到一侧、整片共面不出线。
    seams: HashMap<[usize; 2], bool>,
}

#[derive(Default)]
pub(super) struct Paths {
    pub loops: Vec<Vec<Point>>,
    pub lines: Vec<Segment>,
    pub branches: usize,
}

impl Graph {
    fn vertex(&mut self, p: DVec3) -> usize {
        *self.slots.entry(key(p)).or_insert_with(|| {
            self.vertices.push(p);
            self.links.push(Vec::new());
            self.vertices.len() - 1
        })
    }

    /// side 只用于碰巧沿原边切过的情形；真正跨面的交线无须等邻居。
    pub fn add(&mut self, points: [DVec3; 2], side: Option<bool>) {
        if points[0] == points[1] {
            return;
        }
        let mut edge = points.map(|p| self.vertex(p));
        edge.sort_unstable();
        if let Some(kept) = side
            && *self.seams.entry(edge).or_insert(kept) == kept
        {
            return;
        }
        if self.edges.insert(edge) {
            let [a, b] = edge;
            self.links[a].push(b);
            self.links[b].push(a);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    /// 不对分支猜配对。只有整个连通分量的度都为 2 才封闭；其余边仍可作为
    /// 开放线示意，不能靠 SVG 的隐式闭合把一张开口板填成三角形。
    pub fn paths(self, project: impl Fn(DVec3) -> Point, limits: &[Limit]) -> Paths {
        let mut paths = Paths::default();
        let mut visited = vec![false; self.vertices.len()];
        let mut pending = Vec::new();
        let mut component = Vec::new();
        for (start, neighbors) in self.links.iter().enumerate() {
            if visited[start] || neighbors.is_empty() {
                continue;
            }
            pending.push(start);
            component.clear();
            let mut closed = true;
            while let Some(i) = pending.pop() {
                if std::mem::replace(&mut visited[i], true) {
                    continue;
                }
                let adj = &self.links[i];
                closed &= adj.len() == 2;
                paths.branches += usize::from(adj.len() > 2);
                component.push(i);
                pending.extend(adj.iter().copied().filter(|&j| !visited[j]));
            }
            if !closed {
                for &i in &component {
                    for &j in &self.links[i] {
                        if i >= j {
                            continue;
                        }
                        let segment = [i, j].map(|k| project(self.vertices[k]));
                        if let Some(s) = limits.iter().try_fold(segment, |s, l| l.segment(s))
                            && s[0] != s[1]
                        {
                            paths.lines.push(s);
                        }
                    }
                }
                continue;
            }
            let mut ring = Vec::with_capacity(component.len());
            let (mut prev, mut at) = (start, start);
            loop {
                ring.push(project(self.vertices[at]));
                let next = self.links[at][usize::from(self.links[at][0] == prev)];
                (prev, at) = (at, next);
                if at == start {
                    break;
                }
            }
            paths.loops.push(ring);
        }
        paths
    }
}
