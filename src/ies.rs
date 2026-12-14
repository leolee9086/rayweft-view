//! IES LM-63 远场光度。只解析 TILT 后的 ASCII 数字；厂商标签可能使用旧代码页。
//! 灯具局部 -Z 是出光轴，+X 定义 C0，+Y 定义 C90。灯具旋转和灯泡倾斜修正是不同的量。
use anyhow::{Context, Result, ensure};
use std::f64::consts::PI;
use std::path::Path;
#[derive(Debug)]
pub struct Profile {
    pub kind: u32,
    pub vertical: Vec<f32>,
    pub horizontal: Vec<f32>,
    pub cd: Vec<f32>,
    pub tilt_geometry: Option<u32>,
    pub lumens_per_lamp: f32,
    pub lamps: usize,
    pub meters: [f32; 3],
}
struct Numbers<'a>(std::str::SplitWhitespace<'a>);
impl<'a> Numbers<'a> {
    fn next(&mut self) -> Result<f32> {
        let x = self.0.next().context("光度表截断")?.parse::<f32>()?;
        ensure!(x.is_finite(), "非有限光度值");
        Ok(x)
    }
    fn count(&mut self) -> Result<usize> {
        let n = self.next()?;
        ensure!(n >= 1. && n.fract() == 0., "非法计数 {n}");
        Ok(n as usize)
    }
    fn take(&mut self, n: usize) -> Result<Vec<f32>> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(self.next()?);
        }
        Ok(out)
    }
    fn axis(&mut self, n: usize) -> Result<Vec<f32>> {
        let a = self.take(n)?;
        ensure!(a.windows(2).all(|w| w[1] > w[0]), "测量角必须递增");
        Ok(a)
    }
    fn tilt(&mut self, angle: f32) -> Result<(u32, f32)> {
        let g = u32::try_from(self.count()?)?;
        ensure!((1..=3).contains(&g), "无效 TILT 几何");
        let n = self.count()?;
        let a = self.axis(n)?;
        let f = self.take(n)?;
        ensure!(f.iter().all(|x| *x >= 0.), "负倾斜系数");
        let (i, j, w) = interval(&a, angle);
        Ok((g, f[i] + w * (f[j] - f[i])))
    }
    fn end(&mut self) -> Result<()> {
        ensure!(self.0.next().is_none(), "光度表存在额外数据，检查角度计数");
        Ok(())
    }
}
fn interval(a: &[f32], x: f32) -> (usize, usize, f32) {
    if a.len() == 1 {
        return (0, 0, 0.);
    }
    let j = a.partition_point(|v| *v < x).clamp(1, a.len() - 1);
    (j - 1, j, ((x - a[j - 1]) / (a[j] - a[j - 1])).clamp(0., 1.))
}
fn numeric(bytes: &[u8]) -> Result<String> {
    Ok(std::str::from_utf8(bytes)?.replace(',', " "))
}
impl Profile {
    pub fn open(path: &Path, tilt_deg: f32) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        Self::parse(&bytes, tilt_deg, |name| {
            let dir = path.parent().context("无 IES 目录")?.canonicalize()?;
            let p = dir.join(name).canonicalize()?;
            ensure!(p.starts_with(&dir), "TILT 文件超出配光目录");
            Ok(std::fs::read(p)?)
        })
        .with_context(|| format!("解析配光 {}", path.display()))
    }
    fn parse(
        bytes: &[u8],
        angle: f32,
        external: impl FnOnce(&str) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        ensure!(angle.is_finite(), "灯泡倾角无效");
        let mut offset = 0;
        let mut tilt = None;
        for line in bytes.split_inclusive(|c| *c == 10 || *c == 13) {
            offset += line.len();
            let line = String::from_utf8_lossy(line);
            if let Some((name, value)) = line.trim().split_once('=')
                && name.trim().eq_ignore_ascii_case("TILT")
            {
                tilt = Some(value.trim().to_owned());
                break;
            }
        }
        let tilt = tilt.context("缺少 TILT")?;
        let text = numeric(&bytes[offset..])?;
        let mut n = Numbers(text.split_whitespace());
        let correction = if tilt.eq_ignore_ascii_case("NONE") {
            None
        } else if tilt.eq_ignore_ascii_case("INCLUDE") {
            Some(n.tilt(angle)?)
        } else {
            let s = numeric(&external(&tilt)?)?;
            let mut ext = Numbers(s.split_whitespace());
            let t = ext.tilt(angle)?;
            ext.end()?;
            Some(t)
        };
        let lamps = n.count()?;
        let lumens_per_lamp = n.next()?;
        let multiplier = n.next()?;
        let nv = n.count()?;
        let nh = n.count()?;
        let kind = u32::try_from(n.count()?)?;
        let unit = match n.count()? {
            1 => 0.3048,
            2 => 1.,
            _ => anyhow::bail!("未知灯具长度单位"),
        };
        let meters = [n.next()? * unit, n.next()? * unit, n.next()? * unit];
        let ballast = n.next()?;
        let legacy = n.next()?;
        let _watts = n.next()?;
        let version = String::from_utf8_lossy(
            bytes
                .split(|c| *c == 10 || *c == 13)
                .next()
                .unwrap_or_default(),
        );
        let factor =
            if version.contains("1991") || version.contains("1986") || !version.contains("IES") {
                legacy
            } else {
                1.
            };
        ensure!(
            nv >= 2 && multiplier >= 0. && ballast >= 0. && factor >= 0.,
            "无效光强倍率或测量角数量"
        );
        let scale = multiplier * ballast * factor * correction.map_or(1., |(_, f)| f);
        let vertical = n.axis(nv)?;
        let horizontal = n.axis(nh)?;
        let (v0, v1, h0, h1) = (
            vertical[0],
            vertical[nv - 1],
            horizontal[0],
            horizontal[nh - 1],
        );
        match kind {
            1 => ensure!(
                v0 >= 0.
                    && v1 <= 180.
                    && ((h0 == 0. && [0., 90., 180., 360.].contains(&h1))
                        || (h0 == 90. && h1 == 270.)),
                "非法 Type C 网格：{v0}..{v1} / {h0}..{h1}"
            ),
            2 | 3 => ensure!(
                v0 >= -90. && v1 <= 90. && h0 >= -90. && h1 <= 90.,
                "非法 Type A/B 网格"
            ),
            _ => anyhow::bail!("光度坐标类型 {kind} 未定义"),
        }
        let mut cd = n.take(nv.checked_mul(nh).context("角表溢出")?)?;
        n.end()?;
        for x in &mut cd {
            ensure!(*x >= 0., "负坎德拉测量值");
            *x *= scale;
            ensure!(x.is_finite(), "光强乘积溢出");
        }
        Ok(Self {
            kind,
            vertical,
            horizontal,
            cd,
            tilt_geometry: correction.map(|t| t.0),
            lamps,
            lumens_per_lamp,
            meters,
        })
    }
    pub fn peak(&self) -> f32 {
        self.cd.iter().copied().fold(0., f32::max)
    }
    /// CPU 参考求值：未覆盖的垂直半球没有光；不把测量范围端点拉伸到整个球面。
    pub fn intensity(&self, mut v: f32, mut h: f32) -> f32 {
        let a = &self.vertical;
        let b = &self.horizontal;
        let end = b[b.len() - 1];
        if self.kind == 1 {
            h = h.rem_euclid(360.);
            if b.len() == 1 {
                h = b[0];
            } else if b[0] == 90. {
                if h < 90. {
                    h = 180. - h;
                } else if h > 270. {
                    h = 540. - h;
                }
            } else if end <= 180. {
                h = h.min(360. - h);
                if end == 90. {
                    h = h.min(180. - h);
                }
            }
        } else {
            if a[0] == 0. {
                v = v.abs();
            }
            if b[0] == 0. {
                h = h.abs();
            }
        }
        if !(a[0]..=a[a.len() - 1]).contains(&v) || !(b[0]..=end).contains(&h) {
            return 0.;
        }
        let (i, j, t) = interval(a, v);
        let (k, l, u) = interval(b, h);
        let row = |r: usize| {
            let p = &self.cd[r * a.len()..];
            p[i] + t * (p[j] - p[i])
        };
        row(k) + u * (row(l) - row(k))
    }
    /// 分段线性光强对立体角的解析积分。Type C 的 Jacobian 为 sin(v)，A/B 为 cos(纬度)。
    pub fn lumens(&self) -> f64 {
        fn integral(axis: &[f32], values: &[f64], weight: u8) -> f64 {
            axis.windows(2)
                .zip(values.windows(2))
                .map(|(a, f)| {
                    let x = f64::from(a[0]).to_radians();
                    let y = f64::from(a[1]).to_radians();
                    let slope = (f[1] - f[0]) / (y - x);
                    match weight {
                        1 => f[0] * x.cos() - f[1] * y.cos() + slope * (y.sin() - x.sin()),
                        2 => f[1] * y.sin() - f[0] * x.sin() + slope * (y.cos() - x.cos()),
                        _ => 0.5 * (f[0] + f[1]) * (y - x),
                    }
                })
                .sum()
        }
        let v = &self.vertical;
        let h = &self.horizontal;
        let rows: Vec<_> = self
            .cd
            .chunks_exact(v.len())
            .map(|row| {
                integral(
                    v,
                    &row.iter().copied().map(f64::from).collect::<Vec<_>>(),
                    match self.kind {
                        1 => 1,
                        3 => 2,
                        _ => 0,
                    },
                )
            })
            .collect();
        if self.kind == 1 {
            if h.len() == 1 {
                return rows[0] * 2. * PI;
            }
            return integral(h, &rows, 0) * 360. / f64::from(h[h.len() - 1] - h[0]);
        }
        integral(h, &rows, if self.kind == 2 { 2 } else { 0 })
            * if h[0] == 0. { 2. } else { 1. }
            * if v[0] == 0. { 2. } else { 1. }
    }
}
