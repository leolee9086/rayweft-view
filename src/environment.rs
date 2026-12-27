//! Environment assets stay linear: a clipped sun cannot light a scene correctly.
use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader};
use std::{path::Path, sync::Arc};
use threert_render::{
    desc::Sky,
    world::{Texture, TextureSource, World},
};

const MAP: u32 = 20;
#[derive(Clone, serde::Serialize)]
pub struct Panorama {
    pub name: String,
    width: u32,
    height: u32,
    #[serde(skip)]
    rgba: Arc<Vec<[f32; 4]>>,
}
// 比较一次解码的身份而非逐像素扫描。同名文件重新加载必须触发绑定。
impl PartialEq for Panorama {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.rgba, &other.rgba) && self.name == other.name
    }
}

/// 文档提交的环境。像素不可变，后台存档和建场只克隆共享引用。
#[derive(Clone, PartialEq, bevy_ecs::prelude::Resource, serde::Serialize)]
pub struct Lighting {
    pub map: Panorama,
    pub yaw: f32,
    /// HDR 天球的照明亮度，相对原图每提高一档，光强加倍。与相机曝光无关。
    pub ev: f32,
    /// 相对环境光的相机背景补偿，仅影响直接看见的天空。
    pub background_ev: f32,
    pub visible: bool,
    pub key: f32,
    pub azimuth: f32,
    pub elevation: f32,
    pub diameter: f32,
    pub linked: bool,
}
impl Panorama {
    /// RTXDI FullSample 环境参考（Donut 52efbe37）。这是兼容预设，不是物理日光模型。
    pub(crate) fn sample_sky(sun: glam::Vec3, color: glam::Vec3, diameter: f32) -> Self {
        use glam::Vec3;
        use std::f32::consts::{PI, TAU};
        const H: u32 = 1024;
        const W: u32 = 2 * H;
        let radius = diameter.clamp(0.1, 90.).to_radians() * 0.5;
        let peak = color * (1. / (4. * PI * radius.sin().powi(2))).min(100.);
        let smooth = |x: f32| {
            let t = x.clamp(0., 1.);
            t * t * (3. - 2. * t)
        };
        let mut rgba = Vec::with_capacity((W * H) as usize);
        let azimuth: Vec<_> = (0..W)
            .map(|x| (TAU * ((x as f32 + 0.5) / W as f32 - 0.5)).sin_cos())
            .collect();
        for y in 0..H {
            let lat = PI * (0.5 - (y as f32 + 0.5) / H as f32);
            let (sy, cy) = lat.sin_cos();
            let pole = if lat > 0. {
                Vec3::new(0.017, 0.037, 0.065)
            } else {
                Vec3::new(0.062, 0.059, 0.055)
            };
            let base = Vec3::new(0.05, 0.07, 0.092).lerp(pole, smooth(lat.abs() / (PI / 6.)));
            for &(sx, cx) in &azimuth {
                // 输入纹理遵循 three.js atan2(z, x)，不是烘焙后着色器的 atan2(x, -z)。
                let cos = Vec3::new(cx * cy, sy, sx * cy).dot(sun);
                let mut rgb = base;
                if cos > (radius + 5f32.to_radians()).cos() {
                    let d = cos.min(1.).acos() - radius;
                    let disc = smooth(0.5 - d / (16. * PI / H as f32));
                    let halo = (2. * smooth(0.5 - d / 10f32.to_radians())).min(1.);
                    rgb += peak * disc.max(0.1 * halo.powi(4));
                }
                rgba.push(rgb.extend(1.).to_array());
            }
        }
        Self {
            name: "RTXDI FullSample".into(),
            width: W,
            height: H,
            rgba: Arc::new(rgba),
        }
    }
    pub fn accepts(path: &Path) -> bool {
        path.extension()
            .and_then(|x| x.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("hdr") || s.eq_ignore_ascii_case("exr"))
    }
    pub fn load(path: &Path) -> Result<Self> {
        let name = path
            .file_name()
            .context("missing name")?
            .to_string_lossy()
            .into_owned();
        Self::decode(name, ImageReader::open(path)?)
    }
    pub(crate) fn from_asset(name: String, bytes: Vec<u8>) -> Result<Self> {
        Self::decode(name, ImageReader::new(std::io::Cursor::new(bytes)))
    }
    /// 保留线性 32 位辐亮度；不经过材质的 PNG、色调映射或相机曝光。
    pub(crate) fn write_exr(&self, path: &Path) -> Result<()> {
        let width = self.width as usize;
        exr::prelude::write_rgb_file(path, width, self.height as usize, |x, y| {
            let [r, g, b, _] = self.rgba[y * width + x];
            (r, g, b)
        })
        .context("写入场景环境 EXR")
    }
    fn decode<R: std::io::BufRead + std::io::Seek>(
        name: String,
        reader: ImageReader<R>,
    ) -> Result<Self> {
        let reader = reader.with_guessed_format()?;
        ensure!(
            matches!(
                reader.format(),
                Some(ImageFormat::Hdr | ImageFormat::OpenExr)
            ),
            "expected RGBE HDR or OpenEXR"
        );
        let decoder = reader.into_decoder()?;
        let (width, height) = image::ImageDecoder::dimensions(&decoder);
        ensure!(
            width >= 2
                && height >= 1
                && width <= 16384
                && height <= 8192
                && u64::from(width) * u64::from(height) <= 34_000_000,
            "panorama exceeds 34 MP budget"
        );
        let img = image::DynamicImage::from_decoder(decoder)?.into_rgba32f();
        let mut rgba: Vec<[f32; 4]> = bytemuck::allocation::cast_vec(img.into_raw());
        let mut lit = false;
        for p in &mut rgba {
            for v in &mut p[..3] {
                ensure!(v.is_finite(), "non-finite HDR radiance");
                *v = v.clamp(0., 65504.);
                lit |= *v > 0.;
            }
            p[3] = 1.;
        }
        ensure!(lit, "panorama contains no light");
        Ok(Self {
            name,
            width,
            height,
            rgba: Arc::new(rgba),
        })
    }
}
impl Lighting {
    pub fn new(map: Panorama) -> Self {
        Self {
            map,
            yaw: 0.,
            ev: 0.,
            background_ev: 0.,
            visible: true,
            key: 0.,
            azimuth: 315.,
            elevation: 45.,
            diameter: 1.,
            linked: true,
        }
    }
    /// 环境面板、命令和存档共享同一取值域。拒绝错误参数而非悄悄裁成另一种光照。
    pub fn validate(&self) -> Result<()> {
        for (label, value, range) in [
            ("天球旋转", self.yaw, 0.0..=360.),
            ("照明亮度", self.ev, -12.0..=12.),
            ("背景补偿", self.background_ev, -8.0..=8.),
            ("主光倍率", self.key, 0.0..=8.),
            ("太阳方位", self.azimuth, 0.0..=360.),
            ("太阳高度", self.elevation, 0.0..=90.),
            ("太阳角直径", self.diameter, 0.1..=30.),
        ] {
            ensure!(
                range.contains(&value),
                "{label}超出范围：{value}（{range:?}）"
            );
        }
        Ok(())
    }
    pub(crate) fn apply(&self, world: &mut World) -> Result<()> {
        let map = &self.map;
        world.set_texture(
            MAP,
            Texture {
                source: TextureSource::HdrPixels {
                    width: map.width,
                    height: map.height,
                    flip_y: false,
                    rgba: map.rgba.clone(),
                },
                srgb: false,
                wrap: true,
                repeat: [1.; 2],
                offset: [0.; 2],
            },
        )?;
        let mut environment = world.environment.clone();
        environment.sky = Sky::Hdri {
            texture: MAP,
            intensity: self.ev.clamp(-12., 12.).exp2(),
            rotation: self.yaw.to_radians(),
            sky_light_intensity: 1.,
        };
        environment.background = (!self.visible).then_some([0.055, 0.066, 0.086]);
        world.set_environment(environment);
        // HDR 自带的太阳会投光，默认关掉棚拍主灯，避免叠加双重阴影。
        world.set_light(
            3,
            threert_render::desc::Light::Directional {
                color: [1., 0.96, 0.9],
                intensity: 2.5,
                angular_diameter: self.diameter,
                cast_shadow: true,
                volumetric_scattering: 1.,
                specular_scale: 1.,
            },
        )?;
        let yaw = self.azimuth + if self.linked { self.yaw } else { 0. };
        let rotation = glam::Quat::from_rotation_y(yaw.to_radians())
            * glam::Quat::from_rotation_x(-self.elevation.to_radians());
        world.set_transform(3, glam::Vec3::ZERO, rotation, glam::Vec3::ONE)?;
        world.set_power(3, self.key.max(0.))?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../tests/unit/environment.rs"]
mod tests;
