//! 从一个生效框面求截面图。图元接缝在实例内部拼接；不同实例即使重叠也各自成图。
//! 截交只读源网格；从已绑定实区派生的封口只交给显示、拾取与渲染，不回写 ECS 源模型。
mod binding;
mod caps;
pub(crate) use caps::Cache as CapCache;
pub use caps::{Cap, CapPlan, Caps};
mod graph;
mod pattern;
mod plane;
mod plot;
mod svg;
mod target;
mod tile;
pub use pattern::Pattern;
pub(crate) use pattern::Payload;
pub use plot::RegionId;
pub use svg::{HatchReport, Report};
pub use target::{CheckedPat, DropScene, PatEdit, PatReview, Target};

use super::{
    Visibility,
    slice::{Face, Plane, Slice, Slicer},
};
use crate::{
    native::Label,
    scene::{Document, Geometry, Node},
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::entity::Entity;
use glam::{DVec2, DVec3, Vec3};
use graph::Graph;
use i_overlay::{
    core::{fill_rule::FillRule, overlay_rule::OverlayRule},
    float::overlay::FloatOverlay,
};
pub use plane::Frame;
use plane::Limit;
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

pub type Point = [f64; 2];
pub type Segment = [Point; 2];
/// 第一圈是外边界，后续为孔；不重复首点。孔内的岛单独成为一个区域。
pub type Region = Vec<Vec<Point>>;

#[derive(Clone, Debug)]
pub struct Instance {
    pub entity: Entity,
    pub label: Option<Arc<str>>,
    pub regions: Vec<Region>,
    pub lines: Vec<Segment>,
    /// 二维窗口裁短前，度数超过 2 的节点数。支线可与闭环共存。
    pub branches: usize,
}

#[derive(Clone, Debug)]
pub struct Section {
    pub frame: Frame,
    pub instances: Vec<Instance>,
    owner: Option<Entity>,
    fills: HashMap<RegionId, binding::Resolved>,
    dormant: usize,
}

impl Document {
    /// 机位号从 1 开始；Face 的框和轴从 0 开始。镜头近面不参加独立框的编号。
    pub fn section(&mut self, shot: Option<usize>, face: Face) -> Result<Section> {
        let scope = self
            .shot_visibility(shot)?
            .context("当前机位没有独立裁剪框")?;
        self.section_in(&scope, face)
    }

    fn section_in(&mut self, scope: &Visibility, face: Face) -> Result<Section> {
        let frame = Frame::new(scope, face)?;
        ensure!(
            self.render_asset.is_none(),
            "整模骨骼资产没有可用的逐实例变形截面"
        );
        let mut query = self
            .world
            .query::<(Entity, &Node, &Geometry, Option<&Label>)>();
        let rows = query
            .iter(&self.world)
            .map(|(id, node, mesh, label)| (id, node.global, mesh, label.map(|l| &l.0)));
        let mut section = Section::cut(scope, frame, rows)?;
        section.resolve(&self.world);
        Ok(section)
    }
}

impl Section {
    // 同一份求交供文档导出和后台拖放使用。纯几何阶段不需要借用 ECS 或复制顶点。
    fn cut<'a>(
        scope: &Visibility,
        frame: Frame,
        rows: impl Iterator<Item = (Entity, glam::Mat4, &'a Geometry, Option<&'a Arc<str>>)>,
    ) -> Result<Self> {
        Self::cut_checked(scope, frame, rows, &|| Ok(()))
    }

    // 正在处理的单个网格不强行中断，下一实例开始前交还取消权。
    fn cut_checked<'a>(
        scope: &Visibility,
        frame: Frame,
        rows: impl Iterator<Item = (Entity, glam::Mat4, &'a Geometry, Option<&'a Arc<str>>)>,
        check: &impl Fn() -> Result<()>,
    ) -> Result<Self> {
        let face = frame.face;
        let mut instances = Vec::new();
        let mut boxes = HashMap::new();
        for (id, global, mesh, label) in rows {
            check()?;
            // 隐藏实例不参与截面图，也不生成封口。
            if scope.hidden(id) || !scope.boxes()[face.volume].applies(id) {
                continue;
            }
            let Some(limits) = frame.limits(scope, id) else {
                continue;
            };
            let mut slicer = scope.slicer(id, global)?;
            let plane = slicer.isolate(face).context("裁剪面与实例过滤不一致")?;
            // Arc 在查询期间存活，地址仅作为本次求值的缓存键。
            let bounds = match boxes.entry(mesh.0.as_ptr()) {
                Entry::Occupied(e) => *e.get(),
                Entry::Vacant(e) => *e.insert(bounds(mesh)?),
            };
            if !bounds.is_some_and(|b| crosses(plane, b)) {
                continue;
            }
            let graph = edges(mesh, &mut slicer, plane);
            if graph.is_empty() {
                continue;
            }
            let paths = graph.paths(frame.projector(global), &limits);
            let regions = regions(&paths.loops, &limits);
            if !regions.is_empty() || !paths.lines.is_empty() {
                instances.push(Instance {
                    entity: id,
                    label: label.cloned(),
                    regions,
                    lines: paths.lines,
                    branches: paths.branches,
                });
            }
        }
        instances.sort_unstable_by_key(|part| part.entity);
        Ok(Self {
            frame,
            instances,
            owner: scope.owner(face.volume),
            fills: HashMap::new(),
            dormant: 0,
        })
    }
}

/// 一份共享网格只校验一次。截面导出不经过光栅提取，所以这里也是
/// 外部几何进入双精度切分器前的有限性检查点。
fn bounds(mesh: &Geometry) -> Result<Option<[DVec3; 2]>> {
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = -lo;
    for part in mesh.0.iter() {
        ensure!(
            part.indices.len().is_multiple_of(3)
                && part
                    .indices
                    .iter()
                    .all(|&i| (i as usize) < part.positions.len()),
            "截面网格三角形索引无效"
        );
        for &v in &part.positions {
            let p = Vec3::from(v).as_dvec3();
            ensure!(p.is_finite(), "截面网格含非有限坐标");
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    Ok(lo.is_finite().then_some([lo, hi]))
}

fn crosses(plane: Plane, [lo, hi]: [DVec3; 2]) -> bool {
    let positive = plane.normal.cmpge(DVec3::ZERO);
    let closest = DVec3::select(positive, lo, hi);
    let farthest = DVec3::select(positive, hi, lo);
    // 单纯贴边不发线。点积顺序与 Plane::distances 一致。
    plane.normal.dot(closest) + plane.offset < 0. && plane.normal.dot(farthest) + plane.offset > 0.
}

fn edges(mesh: &Geometry, slicer: &mut Slicer, plane: Plane) -> Graph {
    let mut graph = Graph::default();
    for p in mesh.0.iter() {
        for tri in p.indices.as_chunks::<3>().0 {
            let points = tri.map(|i| p.positions[i as usize]);
            let xyz = points.map(|p| Vec3::from(p).as_dvec3());
            let [a, b, c] = xyz;
            if (b - a).cross(c - a) == DVec3::ZERO {
                continue;
            }
            match slicer.triangle(points) {
                Slice::Cut(poly) => {
                    let position = |w: DVec3| a * w.x + b * w.y + c * w.z;
                    for (start, end) in poly.iter().cycle().skip(poly.len() - 1).zip(poly) {
                        if end.incoming == Some(plane.face) {
                            graph.add([position(start.weights), position(end.weights)], None);
                        }
                    }
                }
                Slice::Inside | Slice::Outside => {
                    // 沿原边切过：两个端点在面上，且第三点不在。交给线网合并
                    // 来自相反两侧的证据；全共面、孤立点和擦边不构成截线。
                    let d = plane.distances(xyz);
                    for i in 0..3 {
                        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                        if d[i] != 0. && d[j] == 0. && d[k] == 0. {
                            graph.add([xyz[j], xyz[k]], Some(d[i] > 0.));
                        }
                    }
                }
            }
        }
    }
    graph
}

fn regions(loops: &[Vec<Point>], limits: &[Limit]) -> Vec<Region> {
    if loops.is_empty() {
        return Vec::new();
    }
    type Overlay = FloatOverlay<Point, i64>;
    if limits.is_empty() {
        return Overlay::from_subj(loops).overlay(OverlayRule::Subject, FillRule::EvenOdd);
    }
    // 从所有原环的包围矩形开始，只需裁一个有界凸窗。最后一次布尔求交，
    // 处理被切断的凹部、碰到窗边的孔及完全落在实体内部的窗口。
    let mut min = DVec2::splat(f64::INFINITY);
    let mut max = DVec2::splat(f64::NEG_INFINITY);
    for &point in loops.iter().flatten() {
        min = min.min(point.into());
        max = max.max(point.into());
    }
    let mut window = vec![
        min.to_array(),
        [max.x, min.y],
        max.to_array(),
        [min.x, max.y],
    ];
    let mut scratch = Vec::new();
    for limit in limits {
        limit.window(&window, &mut scratch);
        if scratch.len() < 3 {
            return Vec::new();
        }
        std::mem::swap(&mut window, &mut scratch);
    }
    Overlay::from_subj_and_clip(loops, &window).overlay(OverlayRule::Intersect, FillRule::EvenOdd)
}

#[cfg(test)]
#[path = "../../tests/unit/hatch.rs"]
mod hatch_tests;

#[cfg(test)]
#[path = "../../tests/unit/section.rs"]
mod tests;
