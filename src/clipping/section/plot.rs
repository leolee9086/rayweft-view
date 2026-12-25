//! PAT 只在真实截面的实区落笔。所有行号、点划相位在裁短前由切面原点决定，
//! 不以轮廓最小点、图纸左上角或每段截线的起点作为零点。
use super::{
    Pattern, Point, Section, Segment,
    pattern::{Content, Family},
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::entity::Entity;
use glam::DVec2;

/// 只在当前求值结果内有效。几何重新求值后必须重新命中，不能持久化区域下标。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegionId {
    pub entity: Entity,
    pub index: usize,
}

impl Section {
    /// 面内投点；孔和未围成实区的开放边不创建目标，重合实例不能按遍历顺序猜选。
    pub fn region_at(&self, point: Point) -> Result<RegionId> {
        self.try_region(point)?
            .context("选点不在封闭实区内，请避开孔洞和开放线")
    }

    pub(super) fn try_region(&self, point: Point) -> Result<Option<RegionId>> {
        let mut hit = None;
        for instance in &self.instances {
            if let Some(id) = instance.pick(point)? {
                ensure!(hit.is_none(), "选点命中多个实例，请先用裁剪框过滤目标");
                hit = Some(id);
            }
        }
        Ok(hit)
    }
}

impl super::Instance {
    /// 重定位只在原实例内，不能改用当前恰好盖住锚点的另一实例。
    pub(super) fn pick(&self, point: Point) -> Result<Option<RegionId>> {
        let p = DVec2::from(point);
        ensure!(p.is_finite(), "截面选点必须为有限坐标");
        let mut hit = None;
        for (index, region) in self.regions.iter().enumerate() {
            let mut inside = false;
            for (a, b) in edges(region) {
                let cross = (b - a).perp_dot(p - a);
                ensure!(
                    cross != 0. || !p.cmpge(a.min(b)).all() || !p.cmple(a.max(b)).all(),
                    "选点位于轮廓线上，请选在目标区域内部"
                );
                if (a.y > p.y) != (b.y > p.y) && (cross > 0.) == (b.y > a.y) {
                    inside = !inside;
                }
            }
            if inside {
                ensure!(hit.is_none(), "选点同时命中多个实区");
                hit = Some(RegionId {
                    entity: self.entity,
                    index,
                });
            }
        }
        Ok(hit)
    }
}

fn edges(region: &[Vec<Point>]) -> impl Iterator<Item = (DVec2, DVec2)> {
    region.iter().flat_map(|ring| {
        ring.iter()
            .zip(ring.iter().cycle().skip(1))
            .map(|(&a, &b)| (a.into(), b.into()))
    })
}

// 约束整张图而非单个环。防止极细间距、长空白或海量细碎构件使导出无界。
const MAX_INK: usize = 1_000_000;
const MAX_WORK: usize = 16_000_000;
#[derive(Debug)]
pub(super) struct Dense;
impl std::fmt::Display for Dense {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PAT 图案过密，请增大每单位米数或缩小截面范围")
    }
}
impl std::error::Error for Dense {}
const TOO_FAR: &str = "PAT 原点或周期超出可分辨范围，请调整图案比例或原点";

#[derive(Default)]
pub(super) struct Plot {
    work: usize,
    /// 每个实区单独指定相位，预算仍由整张图共享。
    pub offset: DVec2,
    pub strokes: usize,
    pub dots: usize,
    /// 面填充按实区计数，不展开成逐个像素或笔画。
    pub surfaces: usize,
}

impl Plot {
    fn charge(&mut self, count: usize) -> Result<()> {
        ensure!(count <= MAX_WORK - self.work, Dense);
        self.work += count;
        Ok(())
    }

    /// 笔画实时交给调用方，避免预建图案贴图。点以首尾相同的线段表示。
    pub fn draw(
        &mut self,
        region: &[Vec<Point>],
        pattern: &Pattern,
        emit: impl FnMut(Segment) -> Result<()>,
    ) -> Result<()> {
        let families = match &pattern.content {
            Content::Pat { families, .. } => families,
            Content::Image(_) | Content::Material(_) => {
                self.surfaces += 1;
                return Ok(());
            }
        };
        self.hatch(region, families, emit)
    }

    pub fn hatch(
        &mut self,
        region: &[Vec<Point>],
        families: &[Family],
        mut emit: impl FnMut(Segment) -> Result<()>,
    ) -> Result<()> {
        let size = region.iter().map(Vec::len).sum::<usize>();
        let mut spans = Vec::new();
        let mut hits = Vec::new();
        for line in families {
            self.charge(size)?;
            spans.clear();
            let base = line.origin + self.offset;
            let project = |p: DVec2| {
                let d = p - base;
                DVec2::new(line.direction.dot(d), line.direction.perp_dot(d))
            };
            for (a, b) in edges(region) {
                let (mut a, mut b) = (project(a), project(b));
                ensure!(a.is_finite() && b.is_finite(), TOO_FAR);
                if a.y > b.y {
                    std::mem::swap(&mut a, &mut b);
                }
                // 半开边：顶点只记一次；极小点成对抵消，水平边不重复计入。
                let start = ordinal((a.y / line.spacing).ceil())?;
                let end = ordinal((b.y / line.spacing).ceil())?;
                if start < end {
                    self.charge((end - start) as usize)?;
                    spans.push(Span { start, end, a, b });
                }
            }
            // 按起始行排序，活跃边紧凑保留在未处理区前方，不扫描空行或整个包围盒。
            spans.sort_unstable_by_key(|e| e.start);
            let (mut first, mut next) = (0, 0);
            let mut row = 0;
            while first < spans.len() {
                if first == next {
                    row = spans[next].start;
                }
                while next < spans.len() && spans[next].start == row {
                    next += 1;
                }
                let y = row as f64 * line.spacing;
                hits.clear();
                // 本行必须读完全部活跃边；退役区的末端只决定下一行的起点。
                let mut retired = first;
                for i in first..next {
                    let e = &spans[i];
                    let f = ((y - e.a.y) / (e.b.y - e.a.y)).clamp(0., 1.);
                    hits.push(e.a.x + (e.b.x - e.a.x) * f);
                    if row + 1 == e.end {
                        spans.swap(retired, i);
                        retired += 1;
                    }
                }
                first = retired;
                hits.sort_unstable_by(f64::total_cmp);
                let (pairs, rest) = hits.as_chunks::<2>();
                ensure!(rest.is_empty(), "PAT 扫描线未闭合");
                let origin = base + line.direction.perp() * y;
                for &[lo, hi] in pairs {
                    if lo >= hi {
                        continue;
                    }
                    let mut stroke = |start: f64, end: f64| {
                        ensure!(self.strokes + self.dots < MAX_INK, Dense);
                        let points = [start, end].map(|x| origin + line.direction * x);
                        ensure!(points.iter().all(|p| p.is_finite()), TOO_FAR);
                        if start == end {
                            self.dots += 1;
                        } else {
                            ensure!(points[0] != points[1], TOO_FAR);
                            self.strokes += 1;
                        }
                        emit(points.map(|p| p.to_array()))
                    };
                    if line.marks.is_empty() {
                        stroke(lo, hi)?;
                    } else {
                        line.dash(row, lo, hi, &mut self.work, stroke)?;
                    }
                }
                row += 1;
            }
        }
        Ok(())
    }
}

struct Span {
    start: i64,
    end: i64,
    a: DVec2,
    b: DVec2,
}

fn ordinal(n: f64) -> Result<i64> {
    // 后面用整数索引生成位置，不反复累加步长，也不能让两个整数落在同一浮点数。
    ensure!(n.abs() < (1_u64 << 52) as f64, TOO_FAR);
    Ok(n as i64)
}

impl Family {
    fn dash(
        &self,
        row: i64,
        lo: f64,
        hi: f64,
        work: &mut usize,
        mut stroke: impl FnMut(f64, f64) -> Result<()>,
    ) -> Result<()> {
        // 沿线错位取周期余数，不把跨度很大的行偏移带入局部线段。
        let phase = (row as f64 * (self.shift % self.period)) % self.period;
        let start = ordinal(((lo - phase) / self.period).floor())?;
        let end = ordinal(((hi - phase) / self.period).floor())?;
        let cost = ((end - start + 1) as usize).saturating_mul(self.marks.len());
        ensure!(cost <= MAX_WORK - *work, Dense);
        *work += cost;
        for i in start..=end {
            let base = (i as f64).mul_add(self.period, phase);
            for &[a, b] in &self.marks {
                let x = base + a;
                if a == b {
                    if lo <= x && x < hi {
                        stroke(x, x)?;
                    }
                } else {
                    let y = base + b;
                    ensure!(x < y, TOO_FAR);
                    if x < hi && y > lo {
                        stroke(x.max(lo), y.min(hi))?;
                    }
                }
            }
        }
        Ok(())
    }
}
