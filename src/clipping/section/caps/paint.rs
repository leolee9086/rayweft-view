//! 截面表面与视口分辨率无关。PAT 复用与 SVG 相同的米制裁线和相位；
//! 图片保留原始纹理并由采样器平铺，而不是为每一块重复图案生成几何。
use super::super::{binding::Resolved, pattern::Content, plot::Plot};
use super::{DVec2, Point, Region, Texture};
use anyhow::{Context, Result, ensure};
use tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

#[derive(Default)]
pub(super) struct Painter {
    images: std::collections::HashMap<usize, Texture>,
}

pub(super) struct Surface {
    pub uv: Vec<[f32; 2]>,
    pub color: [f32; 4],
    pub material: Option<usize>,
    pub albedo: Option<Texture>,
}

impl Painter {
    pub fn surface(
        &mut self,
        region: &Region,
        fill: &Resolved,
        points: &[Point],
    ) -> Result<Surface> {
        let (origin, scale, texture) = match &fill.pattern.content {
            Content::Image(tile) => {
                // 键只在一次求值中使用，绑定在文档中始终存活。
                let key = tile.png.as_ptr() as usize;
                let texture = match self.images.entry(key) {
                    std::collections::hash_map::Entry::Occupied(e) => e.get().clone(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let pixels = image::load_from_memory_with_format(
                            &tile.png,
                            image::ImageFormat::Png,
                        )?
                        .into_rgba8();
                        e.insert(Texture::new(pixels)?).clone()
                    }
                };
                // 仅减去整周期，避免远离框原点时 f32 把小数部分丢掉。
                let size = DVec2::from(tile.size_m);
                let p = DVec2::from(points[0]);
                let start = p - (p - fill.offset).rem_euclid(size);
                (start, DVec2::new(1., -1.) / size, texture)
            }
            Content::Pat { families, .. } => {
                let spacing = families
                    .iter()
                    .map(|f| f.spacing)
                    .fold(f64::INFINITY, f64::min);
                hatch(region, fill, spacing)?
            }
        };
        let uv: Vec<_> = points
            .iter()
            .map(|&p| ((DVec2::from(p) - origin) * scale).as_vec2().to_array())
            .collect();
        ensure!(
            uv.iter().flatten().all(|v| v.is_finite()),
            "截面纹理比例超出可表示范围"
        );
        Ok(Surface {
            uv,
            color: [1.; 4],
            material: None,
            albedo: Some(texture),
        })
    }
}

fn hatch(region: &Region, fill: &Resolved, spacing: f64) -> Result<(DVec2, DVec2, Texture)> {
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = -lo;
    for &p in &region[0] {
        lo = lo.min(p.into());
        hi = hi.max(p.into());
    }
    let span = hi - lo;
    // 每个周期目标 16 像素，极细线族上限为 2048 长边，窄条只按短边用量分配。
    let density = (16. / spacing).clamp(256. / span.max_element(), 2044. / span.max_element());
    let [w, h] = span.to_array().map(|s| (s * density).ceil() as u32 + 4);
    let mut pixels = Pixmap::new(w, h).context("无法创建剖面图案纹理")?;
    pixels.fill(Color::from_rgba8(217, 231, 237, 255));
    let mut pen = Paint::default();
    pen.set_color_rgba8(55, 86, 104, 255);
    let stroke = Stroke {
        width: (0.22 * spacing * density).clamp(1.25, 3.) as f32,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    let mut path = PathBuilder::new();
    let mut count = 0;
    let scale = DVec2::new(density, -density);
    let origin = DVec2::new(lo.x, hi.y) - DVec2::splat(2.) / scale;
    let pixel = |p: Point| ((DVec2::from(p) - origin) * scale).as_vec2().to_array();
    let mut flush = |path: PathBuilder| {
        if let Some(path) = path.finish() {
            pixels.stroke_path(&path, &pen, &stroke, Transform::identity(), None);
        }
    };
    let mut plot = Plot::default();
    plot.offset = fill.offset;
    plot.draw(region, &fill.pattern, |segment| {
        let [[x, y], [u, v]] = segment.map(pixel);
        path.move_to(x, y);
        // PAT 的零长墨段是圆点，交给圆头描边，不丢弃。
        path.line_to(u, v);
        count += 1;
        if count == 4096 {
            flush(std::mem::take(&mut path));
            count = 0;
        }
        Ok(())
    })?;
    flush(path);
    let img = image::RgbaImage::from_raw(w, h, pixels.take()).context("截面纹理长度错误")?;
    Ok((
        origin,
        scale / DVec2::new(f64::from(w), f64::from(h)),
        Texture::new(img)?,
    ))
}
