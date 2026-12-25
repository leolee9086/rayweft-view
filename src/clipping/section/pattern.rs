//! 将一个 PAT 条目编译为切面米制线族。PAT 的原点是图纸坐标，
//! 但 shift、spacing 分别沿线和垂线计量，不能直接当作图纸的 XY 偏移。
use anyhow::{Context, Result, bail, ensure};
use glam::DVec2;

#[derive(Debug, PartialEq)]
pub struct Pattern {
    name: String,
    unit_m: f64,
    pub(super) content: Content,
}

/// 共享框面、实例、锚点与历史。图片不能伪装成零笔画的 PAT，反之亦然。
#[derive(Debug, PartialEq)]
pub(super) enum Content {
    /// 只保留选中条目，不把库的路径、注释或其他条目带进存档。
    Pat {
        source: String,
        families: Vec<Family>,
    },
    Image(super::tile::Tile),
    Material(usize),
}

#[derive(Debug, PartialEq)]
pub(super) struct Family {
    pub direction: DVec2,
    pub origin: DVec2,
    pub shift: f64,
    pub spacing: f64,
    pub period: f64,
    /// 一个周期中有墨的半开区间；同一端点表示点。空表表示连续直线。
    pub marks: Vec<[f64; 2]>,
}

pub(crate) enum Payload<'a> {
    Bytes(&'static str, &'a [u8]),
    Material(usize),
}

// 纹理生成与放置建议用相同的可画范围、边缘留白和目标周期。
pub(super) const TEXTURE_EDGE: u32 = 2048;
pub(super) const PADDING: u32 = 4;
pub(super) const PERIOD_PX: f64 = 16.;

impl Pattern {
    pub const MAX_BYTES: usize = 4 * 1024 * 1024;

    // 老式 DOS 文本会在最后一行后附加 Ctrl+Z，有些还带重复标记和换行。
    // 仅剥离文件尾，不从中间截断；有问题的行仍交由选中条目的语法检查。
    fn lines(text: &str) -> Result<std::str::Lines<'_>> {
        ensure!(text.len() <= Self::MAX_BYTES, "PAT 文本超过 4 MiB");
        let text = text
            .trim_start_matches('\u{feff}')
            .trim_end_matches(|ch: char| ch == '\x1a' || ch.is_whitespace());
        // 有些单图案文件以独占末行的星号收尾。它不是另一个无名条目。
        let body = match text.rsplit_once('\n') {
            Some((body, last)) if last.trim() == "*" => body,
            _ => text,
        };
        Ok(body.lines())
    }

    /// 只列可选名称，不提前编译整库。损坏的另一个图案不能阻止选择正常条目。
    pub fn names(text: &str) -> Result<Vec<&str>> {
        let names: Vec<_> = Self::lines(text)?
            .filter_map(|s| uncomment(s.trim()).strip_prefix('*'))
            .map(header_name)
            .filter(|n| !n.is_empty())
            .collect();
        ensure!(!names.is_empty(), "PAT 缺少 *图案名称");
        Ok(names)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// PAT 为每单位米数，图片为一整幅的宽度。
    pub fn unit_m(&self) -> f64 {
        self.unit_m
    }

    pub(super) fn from_tile(tile: super::tile::Tile, width_m: f64) -> Self {
        Self {
            name: "截面图片".into(),
            unit_m: width_m,
            content: Content::Image(tile),
        }
    }

    pub fn image_size(&self) -> Option<[u32; 2]> {
        match &self.content {
            Content::Image(tile) => Some(tile.pixels),
            Content::Pat { .. } | Content::Material(_) => None,
        }
    }

    /// 持久化稳定的文档槽。行号只在进入文档命令时解析一次。
    pub fn material(slot: usize) -> Self {
        Self {
            name: format!("场景材质 {slot}"),
            unit_m: 1.,
            content: Content::Material(slot),
        }
    }

    pub fn material_slot(&self) -> Option<usize> {
        if let Content::Material(slot) = self.content {
            Some(slot)
        } else {
            None
        }
    }

    pub(crate) fn payload(&self) -> Payload<'_> {
        match &self.content {
            Content::Pat { source, .. } => Payload::Bytes("patBase64", source.as_bytes()),
            Content::Image(tile) => Payload::Bytes("pngBase64", &tile.png),
            Content::Material(id) => Payload::Material(*id),
        }
    }

    /// 只解析选中的条目。库里别的图案即使损坏，也不应阻止这个图案出图。
    pub fn parse(text: &str, name: Option<&str>, unit_m: Option<f64>) -> Result<Self> {
        let wanted = name.map(str::trim);
        let mut units = "MM";
        let mut found = None;
        let mut selected = false;
        let mut source = String::new();
        let mut families = vec![];
        for (index, raw) in Self::lines(text)?.enumerate() {
            let line = index + 1;
            let raw = raw.trim();
            if let Some((key, value)) = raw.split_once('=')
                && key.trim().eq_ignore_ascii_case(";%UNITS")
            {
                units = uncomment(value);
                continue;
            }
            let row = uncomment(raw);
            if row.is_empty() {
                continue;
            }
            if let Some(header) = row.strip_prefix('*') {
                let title = header_name(header);
                selected = wanted.is_none_or(|n| title.eq_ignore_ascii_case(n));
                if selected {
                    ensure!(!title.is_empty(), "PAT 第 {line} 行的图案缺少名称");
                    if found.is_some() {
                        if wanted.is_none() {
                            bail!("PAT 含多个图案，请按名称选择其中一个");
                        }
                        bail!("PAT 第 {line} 行图案名称重复：{title}");
                    }
                    let scale = match unit_m {
                        Some(m) => m,
                        None => unit(units).with_context(|| format!("PAT 第 {line} 行图案单位"))?,
                    };
                    ensure!(
                        scale.is_finite() && scale > 0.,
                        "PAT 每单位米数须为正的有限数"
                    );
                    source.push('*');
                    source.push_str(title);
                    found = Some((title, scale));
                }
            } else if selected && let Some((_, scale)) = found {
                source.push('\n');
                source.push_str(row);
                families
                    .push(Family::parse(row, scale).with_context(|| format!("PAT 第 {line} 行"))?);
            }
        }
        let (title, unit_m) = found.with_context(|| match wanted {
            Some(name) => format!("PAT 中找不到图案：{name}"),
            None => "PAT 缺少 *图案名称".to_string(),
        })?;
        ensure!(!families.is_empty(), "PAT 图案 {title} 没有线族");
        Ok(Self {
            name: title.into(),
            unit_m,
            content: Content::Pat { source, families },
        })
    }
}

fn header_name(header: &str) -> &str {
    header.split(',').next().unwrap_or_default().trim()
}

fn uncomment(s: &str) -> &str {
    s.split_once(';').map_or(s, |(body, _)| body).trim()
}

fn unit(name: &str) -> Result<f64> {
    Ok(match name.to_ascii_uppercase().as_str() {
        "MM" => 0.001,
        "CM" => 0.01,
        "M" => 1.,
        "IN" | "INCH" | "INCHES" => 0.0254,
        "FT" | "FEET" => 0.3048,
        _ => bail!("无法识别 {name}，请指定每单位米数"),
    })
}

impl Family {
    fn parse(row: &str, scale: f64) -> Result<Self> {
        let mut values = row.split(',').enumerate().map(|(i, value)| {
            let raw: f64 = value
                .trim()
                .parse()
                .with_context(|| format!("第 {} 项不是数字", i + 1))?;
            let v = if i == 0 { raw } else { raw * scale };
            ensure!(
                v.is_finite() && (raw == 0. || v != 0.),
                "第 {} 项超出可用范围",
                i + 1
            );
            Ok(v)
        });
        let mut next = || {
            values
                .next()
                .context("需要角度、原点 X/Y、沿线错位和垂直间距")?
        };
        let angle = next()?.rem_euclid(360.);
        // 保证轴向线穿过顶点时完全共线，不靠场景容差吸附。
        let direction = match angle {
            0. => DVec2::X,
            90. => DVec2::Y,
            180. => DVec2::NEG_X,
            270. => DVec2::NEG_Y,
            _ => DVec2::from_angle(angle.to_radians()),
        };
        let origin = DVec2::new(next()?, next()?);
        let shift = next()?;
        let spacing = next()?;
        ensure!(spacing != 0., "线族的垂直间距不能为零");
        let mut period = 0.;
        let mut marks = vec![];
        let mut has_gap = false;
        for value in values {
            let length = value?;
            let end = period + length.abs();
            ensure!(
                end.is_finite() && (length == 0. || end > period),
                "点划周期超出可用精度"
            );
            if length >= 0. {
                marks.push([period, end]);
            } else {
                has_gap = true;
            }
            period = end;
        }
        ensure!(marks.is_empty() || period > 0., "点划周期不能全为零");
        ensure!(!has_gap || !marks.is_empty(), "点划周期不能只有空白");
        if !has_gap {
            marks.clear();
        }
        // 负间距只改变枚举方向，沿线错位也必须反号。
        Ok(Self {
            direction,
            origin,
            shift: shift * spacing.signum(),
            spacing: spacing.abs(),
            period,
            marks,
        })
    }
}
