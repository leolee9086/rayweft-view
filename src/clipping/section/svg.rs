//! 图纸按切面正交坐标计米，移至局部原点后翻转竖轴。路径始终来自同一份 Section。
use super::{Point, Section};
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
}

struct Sheet {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    pad: f64,
    pen: f64,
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
    pub fn write_svg(&self, mut out: impl Write) -> Result<Report> {
        let sheet = Sheet::new(self)?;
        let mut stats = Report {
            instances: self.instances.len(),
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
            for region in &part.regions {
                write!(out, r##"<path fill="#d9e7ed" fill-rule="evenodd" d=""##)?;
                for ring in region {
                    sheet.path(&mut out, ring)?;
                    write!(out, "Z ")?;
                }
                writeln!(out, r#""/>"#)?;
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
        writeln!(out, "</svg>")?;
        out.flush()?;
        Ok(stats)
    }
}
