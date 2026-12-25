//! 数据源只在这里解析。预览、拾取和光追共享同一份生成结果和米制纹理坐标。
use super::super::{
    binding::Resolved,
    pattern::{Content, Family, PADDING, PERIOD_PX, TEXTURE_EDGE},
    plot::Plot,
};
use super::{DVec2, Point, Region, Texture};
use anyhow::{Context, Result, ensure};
use rayweft_material_api::{
    Recipe,
    generation::{Domain, Generated, Generator, Mapping, Response},
};
use std::{collections::HashMap, sync::Arc};
use tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

pub(super) struct Painter<'a> {
    source: &'a super::Source,
    images: HashMap<usize, Arc<image::RgbaImage>>,
}

pub(super) struct Surface {
    pub uv: Vec<[f32; 2]>,
    pub material: Option<usize>,
    pub generated: Generated,
}

impl<'a> Painter<'a> {
    pub fn new(source: &'a super::Source) -> Self {
        Self {
            source,
            images: HashMap::new(),
        }
    }
    pub fn surface(
        &mut self,
        region: &Region,
        fill: &Resolved,
        points: &[Point],
    ) -> Result<Surface> {
        let domain = Domain {
            rings: region,
            phase_m: fill.offset.to_array(),
            max_edge_px: TEXTURE_EDGE,
        };
        // 注册在绑定层的来源只负责构造生成器，后端永远无需解析 PAT 或识别资源格式。
        let generator: &dyn Generator = match &fill.pattern.content {
            Content::Image(tile) => {
                // 只在本次冻结内共享；源绑定在求值期间始终存活。
                let pixels = match self.images.entry(tile.png.as_ptr() as usize) {
                    std::collections::hash_map::Entry::Occupied(e) => e.get().clone(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let pixels = image::load_from_memory_with_format(
                            &tile.png,
                            image::ImageFormat::Png,
                        )?
                        .into_rgba8();
                        e.insert(Texture::new(pixels)?.pixels).clone()
                    }
                };
                &Tile {
                    pixels,
                    size: tile.size_m.into(),
                }
            }
            Content::Pat { families, .. } => &Hatch(families),
            Content::Material(id) => &SceneMaterial(self.source.material(*id)?),
        };
        let generated = generator.generate(domain)?;
        let uv: Vec<_> = points.iter().map(|&p| generated.mapping.uv(p)).collect();
        ensure!(
            uv.iter().flatten().all(|v| v.is_finite()),
            "截面纹理比例超出可表示范围"
        );
        Ok(Surface {
            uv,
            material: fill.pattern.material_slot(),
            generated,
        })
    }
}

fn graphic(origin: DVec2, scale: DVec2, pixels: Arc<image::RgbaImage>, cutoff: f32) -> Generated {
    let mut recipe = Recipe::default();
    recipe.maps[0] = Some(pixels);
    recipe.settings.cutoff = cutoff;
    Generated {
        mapping: Mapping {
            origin_m: origin.to_array(),
            du: [scale.x, 0.],
            dv: [0., scale.y],
            translation: [0.; 2],
        },
        response: Response::Graphic,
        recipe,
    }
}

/// 标准材质也只读米制域。把重复、旋转、偏移一次性合入映射，所有后端使用
/// 同一套顶点 UV；不能在光追的涂层里再做一次，或改用世界轴投影。
struct SceneMaterial<'a>(&'a Recipe);
impl Generator for SceneMaterial<'_> {
    fn generate(&self, domain: Domain<'_>) -> Result<Generated> {
        Ok(scene_material(self.0, domain.phase_m))
    }
}

pub(super) fn scene_material(input: &Recipe, phase_m: [f64; 2]) -> Generated {
    let mut recipe = input.clone();
    let s = &mut recipe.settings;
    let (sin, cos) = f64::from(s.degrees).to_radians().sin_cos();
    let [x, y] = s.repeat.map(f64::from);
    let mapping = Mapping {
        origin_m: phase_m,
        du: [x * cos, y * sin],
        dv: [x * sin, -y * cos],
        translation: s.offset.map(f64::from),
    };
    s.planar = false;
    s.repeat = [1.; 2];
    s.offset = [0.; 2];
    s.degrees = 0.;
    Generated {
        response: Response::Surface,
        recipe,
        mapping,
    }
}

struct Tile {
    pixels: Arc<image::RgbaImage>,
    size: DVec2,
}
impl Generator for Tile {
    fn generate(&self, domain: Domain<'_>) -> Result<Generated> {
        // 仅减去整周期，避免远离框原点时 f32 把小数部分丢掉。
        let p = DVec2::from(domain.rings[0][0]);
        let start = p - (p - DVec2::from(domain.phase_m)).rem_euclid(self.size);
        Ok(graphic(
            start,
            DVec2::new(1., -1.) / self.size,
            self.pixels.clone(),
            0.5,
        ))
    }
}

struct Hatch<'a>(&'a [Family]);
impl Generator for Hatch<'_> {
    fn generate(&self, domain: Domain<'_>) -> Result<Generated> {
        let spacing = self
            .0
            .iter()
            .map(|f| f.spacing)
            .fold(f64::INFINITY, f64::min);
        let region = domain.rings;
        let mut lo = DVec2::splat(f64::INFINITY);
        let mut hi = -lo;
        for &p in &region[0] {
            lo = lo.min(p.into());
            hi = hi.max(p.into());
        }
        let span = hi - lo;
        // 每个周期目标 16 像素，极细线族上限为 调用方指定的长边预算，窄条只按短边用量分配。
        let budget = f64::from(
            domain
                .max_edge_px
                .checked_sub(PADDING)
                .filter(|v| *v > 0)
                .context("图案分辨率过小")?,
        );
        let density = (PERIOD_PX / spacing).clamp(
            budget.min(256.) / span.max_element(),
            budget / span.max_element(),
        );
        let [w, h] = span
            .to_array()
            .map(|s| (s * density).ceil() as u32 + PADDING);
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
        let origin = DVec2::new(lo.x, hi.y) - DVec2::splat(f64::from(PADDING) * 0.5) / scale;
        let pixel = |p: Point| ((DVec2::from(p) - origin) * scale).as_vec2().to_array();
        let mut flush = |path: PathBuilder| {
            if let Some(path) = path.finish() {
                pixels.stroke_path(&path, &pen, &stroke, Transform::identity(), None);
            }
        };
        let mut plot = Plot::default();
        plot.offset = domain.phase_m.into();
        plot.hatch(region, self.0, |segment| {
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
        Ok(graphic(
            origin,
            scale / DVec2::new(f64::from(w), f64::from(h)),
            Texture::new(img)?.pixels,
            0.,
        ))
    }
}
