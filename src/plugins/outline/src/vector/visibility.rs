//! 视空间 +Z 朝向观察者。沿线段参数 t 裁切三个投影半平面及一个深度半空间。
//! 遮挡可能只在边中间的一小段；不能用固定采样或深度图代替精确分段。
use super::EPS;
use glam::DVec3;

#[derive(Clone, Copy)]
struct Bounds {
    lo: DVec3,
    hi: DVec3,
}
impl Bounds {
    fn new(a: DVec3, b: DVec3) -> Self {
        Self {
            lo: a.min(b),
            hi: a.max(b),
        }
    }
    fn union(self, b: Self) -> Self {
        Self {
            lo: self.lo.min(b.lo),
            hi: self.hi.max(b.hi),
        }
    }
    fn can_hide(self, edge: Self) -> bool {
        self.hi.z > edge.lo.z + EPS
            && self.lo.x <= edge.hi.x + EPS
            && self.hi.x >= edge.lo.x - EPS
            && self.lo.y <= edge.hi.y + EPS
            && self.hi.y >= edge.lo.y - EPS
    }
}

struct Face {
    corners: [u32; 3],
    bounds: Bounds,
}
enum Branch {
    Leaf(std::ops::Range<usize>),
    Split(usize, usize),
}
struct Node {
    bounds: Bounds,
    branch: Branch,
}

pub(super) struct Occluders<'a> {
    points: &'a [DVec3],
    faces: Vec<Face>,
    nodes: Vec<Node>,
    hidden: Vec<[f64; 2]>,
}

fn build(faces: &mut [Face], offset: usize, nodes: &mut Vec<Node>) -> usize {
    let bounds = faces
        .iter()
        .map(|f| f.bounds)
        .reduce(Bounds::union)
        .unwrap();
    let branch = if faces.len() <= 8 {
        Branch::Leaf(offset..offset + faces.len())
    } else {
        let extent = bounds.hi - bounds.lo;
        let k = usize::from(extent.y > extent.x);
        let mid = faces.len() / 2;
        let key = |f: &Face| f.bounds.lo[k] + f.bounds.hi[k];
        faces.select_nth_unstable_by(mid, |a, b| key(a).total_cmp(&key(b)));
        let (l, r) = faces.split_at_mut(mid);
        Branch::Split(build(l, offset, nodes), build(r, offset + mid, nodes))
    };
    nodes.push(Node { bounds, branch });
    nodes.len() - 1
}

// 将 t 限制到 f(t) >= 0，f(0)=a，f(1)=b。
fn clip([lo, hi]: &mut [f64; 2], a: f64, b: f64) -> bool {
    if a < 0. {
        if b < 0. {
            return false;
        }
        *lo = lo.max(a / (a - b));
    } else if b < 0. {
        *hi = hi.min(a / (a - b));
    }
    *hi > *lo
}

fn interval([a, b, c]: [DVec3; 3], p: DVec3, q: DVec3) -> Option<[f64; 2]> {
    let n = (b - a).cross(c - a);
    let sign = n.z.signum();
    let mut t = [0., 1.];
    // n.z 的正负取决于三角形绕序。直接比较有向距离，避免近侧面除以极小数。
    let depth = |v: DVec3| sign * n.dot(a - v) - EPS * n.length();
    if !clip(&mut t, depth(p), depth(q)) {
        return None;
    }
    for (u, v) in [(a, b), (b, c), (c, a)] {
        let e = (v - u).truncate();
        let side = |x: DVec3| sign * e.perp_dot((x - u).truncate()) + EPS * e.length();
        if !clip(&mut t, side(p), side(q)) {
            return None;
        }
    }
    Some(t)
}

impl<'a> Occluders<'a> {
    pub fn new(points: &'a [DVec3], triangles: &[[u32; 3]]) -> Self {
        let mut faces = Vec::with_capacity(triangles.len());
        for &corners in triangles {
            let [a, b, c] = corners.map(|i| points[i as usize]);
            let n = (b - a).cross(c - a);
            // 观察方向平行于面时没有遮挡面积，也不能据此删除投影轮廓。
            if n.z.abs() <= EPS * n.length() {
                continue;
            }
            faces.push(Face {
                corners,
                bounds: Bounds::new(a, b).union(Bounds::new(c, c)),
            });
        }
        let mut nodes = Vec::new();
        if !faces.is_empty() {
            build(&mut faces, 0, &mut nodes);
        }
        Self {
            points,
            faces,
            nodes,
            hidden: Vec::new(),
        }
    }
    // 仅给已经过精确消隐的线标记语义。沿投影法线探测两侧是否都有选区面，
    // 不用离散采样去截线，也不把三角形自身的反面当成背景。
    pub fn backed(&self, p: glam::DVec2, delta: glam::DVec2) -> bool {
        let Some(root) = self.nodes.len().checked_sub(1) else {
            return false;
        };
        self.covers(root, p - delta) && self.covers(root, p + delta)
    }

    fn covers(&self, index: usize, p: glam::DVec2) -> bool {
        let node = &self.nodes[index];
        if p.cmplt(node.bounds.lo.truncate()).any() || p.cmpgt(node.bounds.hi.truncate()).any() {
            return false;
        }
        match &node.branch {
            Branch::Split(l, r) => self.covers(*l, p) || self.covers(*r, p),
            Branch::Leaf(range) => self.faces[range.clone()].iter().any(|f| {
                let [a, b, c] = f.corners.map(|i| self.points[i as usize].truncate());
                let side = |a: glam::DVec2, b: glam::DVec2| (b - a).perp_dot(p - a);
                let (x, y, z) = (side(a, b), side(b, c), side(c, a));
                x.min(y).min(z) >= 0. || x.max(y).max(z) <= 0.
            }),
        }
    }

    fn collect(&mut self, index: usize, edge: Bounds, p: DVec3, q: DVec3) {
        let node = &self.nodes[index];
        if !node.bounds.can_hide(edge) {
            return;
        }
        match &node.branch {
            Branch::Leaf(range) => {
                for face in &self.faces[range.clone()] {
                    if face.bounds.can_hide(edge)
                        && let Some(t) =
                            interval(face.corners.map(|i| self.points[i as usize]), p, q)
                    {
                        self.hidden.push(t);
                        if t == [0., 1.] {
                            return;
                        }
                    }
                }
            }
            &Branch::Split(l, r) => {
                self.collect(l, edge, p, q);
                if self.hidden.last() != Some(&[0., 1.]) {
                    self.collect(r, edge, p, q);
                }
            }
        }
    }
    pub fn visible(&mut self, p: DVec3, q: DVec3, mut emit: impl FnMut(f64, f64)) {
        self.hidden.clear();
        if let Some(root) = self.nodes.len().checked_sub(1) {
            self.collect(root, Bounds::new(p, q), p, q);
        }
        if self.hidden.last() == Some(&[0., 1.]) {
            return;
        }
        self.hidden.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
        let mut cursor: f64 = 0.;
        for &[start, end] in &self.hidden {
            if start > cursor + EPS {
                emit(cursor, start);
            }
            cursor = cursor.max(end);
        }
        if cursor < 1. - EPS {
            emit(cursor, 1.);
        }
    }
}
