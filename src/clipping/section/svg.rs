//! 图纸按切面正交坐标计米，移至局部原点后翻转竖轴。路径始终来自同一份 Section。
use super::{Pattern, Point, Region, RegionId, Section, plot::Plot};
use anyhow::{Result, ensure};
use glam::DVec2;
use std::io::Write;

#[derive(Default, Debug, serde::Serialize)]
pub struct Report {
    pub instances: usize,
    pub regions: usize,
    pub holes: usize,
    pub open_segments: usize,
    pub branch_points: usize,
    /// 逐实例累计，不对不同构件做布尔并集。
    pub area_m2: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hatch: Option<HatchReport>,
    /// 仅列出本次按文档绘制的图案。临时 PAT 仍使用原 hatch 回执。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fills: Vec<HatchReport>,
    #[serde(skip_serializing_if = "is_zero")]
    pub dormant: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, serde::Serialize)]
pub struct HatchReport {
    pub name: String,
    pub unit_m: f64,
    pub regions: usize,
    pub strokes: usize,
    pub dots: usize,
    pub at_m: Option<Point>,
}

struct Sheet {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    pad: f64,
    pen: f64,
}

struct Hatch<'a> {
    pattern: &'a Pattern,
    target: Option<RegionId>,
    at: Option<Point>,
}

#[derive(Default)]
struct Ink {
    plot: Plot,
    count: usize,
}

impl Sheet {
    fn new(section: &Section) -> Result<Self> {
        let mut min = DVec2::splat(f64::INFINITY);
        let mut max = -min;
        for part in &section.instances {
            for &point in part
                .regions
                .iter()
                .flatten()
                .flatten()
                .chain(part.lines.iter().flatten())
            {
                min = min.min(point.into());
                max = max.max(point.into());
            }
        }
        let span = (max - min).max_element();
        ensure!(
            span.is_finite() && span > 0.,
            "该框面没有可绘制的截线，请检查机位、过滤和切面位置"
        );
        // 即使只切到一条水平线，留白也使图纸有正的宽和高。
        let pad = span * 0.025;
        Ok(Self {
            pad,
            left: min.x,
            top: max.y,
            width: max.x - min.x + 2. * pad,
            height: max.y - min.y + 2. * pad,
            pen: span * 0.0015,
        })
    }

    fn path(&self, out: &mut impl Write, points: &[Point]) -> Result<()> {
        for (i, &[x, y]) in points.iter().enumerate() {
            let op = if i == 0 { "M" } else { "L" };
            write!(out, "{op}{} {} ", x - self.left, self.top - y)?;
        }
        Ok(())
    }
}

impl Ink {
    fn draw(
        &mut self,
        sheet: &Sheet,
        out: &mut impl Write,
        region: &Region,
        pattern: &Pattern,
    ) -> Result<()> {
        let width = pattern
            .families
            .iter()
            .map(|f| f.spacing * 0.22)
            .fold(f64::INFINITY, f64::min);
        self.count += 1;
        let id = self.count;
        // 笔画中心已经裁短。再约束笔宽与圆头，孔边、锐角和点也不能洇到实区外。
        write!(
            out,
            r#"<defs><clipPath id="ink-{id}"><path clip-rule="evenodd" d=""#
        )?;
        for ring in region {
            sheet.path(out, ring)?;
            write!(out, "Z ")?;
        }
        writeln!(out, r#""/></clipPath></defs>"#)?;
        write!(
            out,
            r##"<path class="hatch" fill="none" stroke="#375668" stroke-width="{}" clip-path="url(#ink-{id})" d=""##,
            width.min(sheet.pen * 0.5)
        )?;
        self.plot
            .draw(region, pattern, |segment| sheet.path(out, &segment))?;
        writeln!(out, r#""/>"#)?;
        Ok(())
    }
}

fn title(out: &mut impl Write, name: &str) -> Result<()> {
    write!(out, "<title>")?;
    for c in name.chars() {
        match c {
            '&' => write!(out, "&amp;")?,
            '<' => write!(out, "&lt;")?,
            '>' => write!(out, "&gt;")?,
            // XML 1.0 的禁用字符只替换在显示名称中，保留原文档。
            '\t' | '\n' | '\r' => write!(out, "{c}")?,
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => write!(out, "�")?,
            _ => write!(out, "{c}")?,
        }
    }
    writeln!(out, "</title>")?;
    Ok(())
}

fn area(ring: &[Point]) -> f64 {
    // 相对首点累加，远离框中心的小图形也不必抵消两个巨大的绝对面积。
    let origin = DVec2::from(ring[0]);
    ring.array_windows::<2>()
        .map(|ab| {
            let [a, b] = ab.map(|p| DVec2::from(p) - origin);
            a.perp_dot(b)
        })
        .sum::<f64>()
        .abs()
        * 0.5
}

impl Section {
    /// 闭环按奇偶规则留孔；开放边只画虚线，绝不隐式连首尾。
    pub fn write_svg(&self, out: impl Write) -> Result<Report> {
        self.write_sheet(out, None, None)
    }

    /// 高亮与真正放置共用 region_at；选中路径仍用奇偶规则扣除所有孔。
    pub fn write_highlight_svg(&self, out: impl Write, at: Point) -> Result<Report> {
        self.write_sheet(out, None, Some(self.region_at(at)?))
    }

    /// at 是未平移、未翻转的框面 (u, v) 米制坐标，选点不改变图案原点。
    pub fn write_pattern_svg(
        &self,
        out: impl Write,
        pattern: &Pattern,
        at: Option<Point>,
    ) -> Result<Report> {
        let target = at.map(|p| self.region_at(p)).transpose()?;
        self.write_sheet(
            out,
            Some(Hatch {
                pattern,
                target,
                at,
            }),
            None,
        )
    }

    fn write_sheet(
        &self,
        mut out: impl Write,
        hatch: Option<Hatch<'_>>,
        highlight: Option<RegionId>,
    ) -> Result<Report> {
        let mut ink = Ink::default();
        let sheet = Sheet::new(self)?;
        let mut stats = Report {
            instances: self.instances.len(),
            dormant: if hatch.is_none() { self.dormant } else { 0 },
            ..Report::default()
        };
        let pad = sheet.pad;
        writeln!(
            out,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{} {} {} {}" data-left-m="{}" data-top-m="{}" stroke="#192735" stroke-width="{}" stroke-linejoin="round" stroke-linecap="round">"##,
            -pad, -pad, sheet.width, sheet.height, sheet.left, sheet.top, sheet.pen
        )?;
        for part in &self.instances {
            writeln!(out, r#"<g data-entity="{}">"#, part.entity.to_bits())?;
            if let Some(name) = &part.label {
                title(&mut out, name)?;
            }
            stats.branch_points += part.branches;
            for (index, region) in part.regions.iter().enumerate() {
                let id = RegionId {
                    entity: part.entity,
                    index,
                };
                let color = if highlight == Some(id) {
                    "#ffbd45"
                } else {
                    "#d9e7ed"
                };
                write!(out, r#"<path fill="{color}" fill-rule="evenodd" d=""#)?;
                for ring in region {
                    sheet.path(&mut out, ring)?;
                    write!(out, "Z ")?;
                }
                writeln!(out, r#""/>"#)?;
                if let Some(temp) = &hatch {
                    if temp.target.is_none_or(|target| target == id) {
                        ink.draw(&sheet, &mut out, region, temp.pattern)?;
                    }
                } else if let Some(fill) = self.fills.get(&id).filter(|r| !r.conflict) {
                    let (lines, dots) = (ink.plot.strokes, ink.plot.dots);
                    ink.plot.offset = fill.offset;
                    ink.draw(&sheet, &mut out, region, &fill.pattern)?;
                    stats.fills.push(HatchReport {
                        name: fill.pattern.name().into(),
                        unit_m: fill.pattern.unit_m(),
                        regions: 1,
                        strokes: ink.plot.strokes - lines,
                        dots: ink.plot.dots - dots,
                        at_m: Some(fill.at),
                    });
                }
                stats.regions += 1;
                stats.holes += region.len() - 1;
                stats.area_m2 +=
                    area(&region[0]) - region[1..].iter().map(|h| area(h)).sum::<f64>();
            }
            if !part.lines.is_empty() {
                write!(
                    out,
                    r#"<path fill="none" stroke-dasharray="{} {}" d=""#,
                    sheet.pen * 5.,
                    sheet.pen * 3.
                )?;
                for line in &part.lines {
                    sheet.path(&mut out, line)?;
                }
                writeln!(out, r#""/>"#)?;
                stats.open_segments += part.lines.len();
            }
            writeln!(out, "</g>")?;
        }
        if let Some(temp) = hatch {
            ensure!(ink.count > 0, "该截面只有开放线，没有可填充的区域");
            ensure!(
                ink.plot.strokes + ink.plot.dots > 0,
                "图案未落入实区，请调整间距或原点"
            );
            stats.hatch = Some(HatchReport {
                name: temp.pattern.name().into(),
                unit_m: temp.pattern.unit_m(),
                regions: ink.count,
                strokes: ink.plot.strokes,
                dots: ink.plot.dots,
                at_m: temp.at,
            });
        }
        writeln!(out, "</svg>")?;
        out.flush()?;
        Ok(stats)
    }
}
