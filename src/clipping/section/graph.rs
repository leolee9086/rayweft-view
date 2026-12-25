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

    /// 精确闭环保留原路径。只有含断头或分支的实例才需要在米制截面内构面。
    pub fn paths(self, project: impl Fn(DVec3) -> Point, limits: &[Limit]) -> Paths {
        if self.links.iter().any(|v| !v.is_empty() && v.len() != 2) {
            return outline::recover(self, project, limits);
        }
        let mut paths = Paths::default();
        let mut visited = vec![false; self.vertices.len()];
        for (start, links) in self.links.iter().enumerate() {
            if links.is_empty() || visited[start] {
                continue;
            }
            let mut ring = Vec::new();
            let (mut prev, mut at) = (start, start);
            while !visited[at] {
                visited[at] = true;
                ring.push(project(self.vertices[at]));
                let next = self.links[at][usize::from(self.links[at][0] == prev)];
                (prev, at) = (at, next);
            }
            paths.loops.push(ring);
        }
        paths
    }
}

mod outline;
