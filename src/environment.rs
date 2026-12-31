//! Environment assets stay linear: a clipped sun cannot light a scene correctly.
use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader};
use std::{ops::RangeInclusive, path::Path, sync::Arc};
use threert_render::{
    desc::Sky,
    world::{Texture, TextureSource, World},
};

const MAP: u32 = 20;
const STUDIO: &str = "内置影棚";
const STUDIO_W: u32 = 512;
const STUDIO_H: u32 = STUDIO_W / 2;
const ZENITH: [f32; 3] = [0.8, 0.88, 1.];
const HORIZON: [f32; 3] = [1., 0.97, 0.94];
const GROUND: [f32; 3] = [0.25, 0.22, 0.2];
const STUDIO_SCALE: f32 = 0.8;
/// 色温取值范围（K）。面板、浏览器命令、USD 读写与校验共用同一域。
pub const KELVIN_MIN: f32 = 1000.;
pub const KELVIN_MAX: f32 = 15000.;
pub const KELVIN_RANGE: RangeInclusive<f32> = KELVIN_MIN..=KELVIN_MAX;
/// 白点：6500 K 的增益恰为 1，环境色温 6500 K 与旧版天球逐像素相同（无偏色）。
pub const NEUTRAL_KELVIN: f32 = 6500.;
/// 开启色温时的建议预设：太阳 5500 K，环境 6500 K。
pub const SUN_KELVIN_PRESET: f32 = 5500.;
pub const ENVIRONMENT_KELVIN_PRESET: f32 = NEUTRAL_KELVIN;
/// 旧版主光（太阳）的原色。开启太阳色温时在它之上乘色温增益，6500 K 时保持不变。
pub const SUN_COLOR: [f32; 3] = [1., 0.96, 0.9];
/// 半精度浮点的最大有限值。解码和色温副本都停在这里，乘色温不会溢出成无穷高光。
const HDR_MAX: f32 = 65504.;

/// 色温相对 6500 K 白点的线性 sRGB 增益，6500 K 恰为 [1, 1, 1]。
/// 与灯具色温共用 Krystek (1985) 的 CIE 1960 uv 普朗克轨迹
/// （`transforms::lights::blackbody`），只是按 6500 K 归一，与 UsdLux
/// `inputs:colorTemperature` 以 6500 K 为白点的约定一致；低色温越出 sRGB 的负通道已裁掉。
pub fn kelvin_tint(kelvin: f32) -> [f32; 3] {
    let white = crate::transforms::lights::blackbody(NEUTRAL_KELVIN);
    let color = crate::transforms::lights::blackbody(kelvin);
    [
        color[0] / white[0],
        color[1] / white[1],
        color[2] / white[2],
    ]
}

pub(crate) fn studio_sky(ev: f32) -> Sky {
    Sky::Gradient {
        zenith: ZENITH,
        horizon: HORIZON,
        ground: GROUND,
        intensity: STUDIO_SCALE * ev.exp2(),
        horizon_exponent: None,
        glow: None,
        clouds: None,
        sky_light_intensity: 1.,
    }
}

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
    /// 太阳（主光）色温（K）。None 保留旧版主光原色；Some 时主光颜色为旧版原色乘色温增益。
    pub sun_kelvin: Option<f32>,
    /// 环境（天球）色温（K）。None 保留旧版天球原色；6500 K 无偏色，与旧版逐像素相同。
    pub environment_kelvin: Option<f32>,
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
                *v = v.clamp(0., HDR_MAX);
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
    /// 仅在首次编辑时提交。原生光追保留解析天空，外部 USD 阅读器可读取等价的线性天球。
    pub fn studio() -> Self {
        static MAP: std::sync::OnceLock<Panorama> = std::sync::OnceLock::new();
        let map = MAP.get_or_init(|| {
            let mut rgba = Vec::with_capacity((STUDIO_W * STUDIO_H) as usize);
            let horizon = glam::Vec3::from(HORIZON);
            for row in 0..STUDIO_H {
                let elevation = 1. - 2. * (row as f32 + 0.5) / STUDIO_H as f32;
                let value = if elevation >= 0. {
                    horizon.lerp(ZENITH.into(), elevation.powf(0.45))
                } else {
                    let down = (-elevation * std::f32::consts::FRAC_PI_2).sin();
                    horizon.lerp(GROUND.into(), (down / 0.08).min(1.))
                };
                let pixel = (value * STUDIO_SCALE).extend(1.).to_array();
                rgba.extend(std::iter::repeat_n(pixel, STUDIO_W as usize));
            }
            Panorama {
                name: STUDIO.into(),
                width: STUDIO_W,
                height: STUDIO_H,
                rgba: Arc::new(rgba),
            }
        });
        let (azimuth, elevation) = studio_sun();
        Self {
            visible: false,
            key: 1.,
            diameter: 12.,
            azimuth,
            elevation,
            linked: false,
            ..Self::new(map.clone())
        }
    }

    pub fn is_studio(&self) -> bool {
        self.map.name == STUDIO && (self.map.width, self.map.height) == (STUDIO_W, STUDIO_H)
    }

    pub fn reset(&self) -> Self {
        if self.is_studio() {
            Self::studio()
        } else {
            Self::new(self.map.clone())
        }
    }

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
            sun_kelvin: None,
            environment_kelvin: None,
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
        for (label, value) in [
            ("太阳色温", self.sun_kelvin),
            ("环境色温", self.environment_kelvin),
        ] {
            if let Some(kelvin) = value {
                ensure!(
                    kelvin.is_finite() && KELVIN_RANGE.contains(&kelvin),
                    "{label}超出范围：{kelvin}（{KELVIN_RANGE:?}）"
                );
            }
        }
        Ok(())
    }
    /// 天球色温增益。None 和 6500 K 白点都返回 None：不产生副本，不碰任何像素。
    fn environment_tint(&self) -> Option<[f32; 3]> {
        let tint = kelvin_tint(self.environment_kelvin?);
        (tint != [1.; 3]).then_some(tint)
    }
    /// 主光颜色：None 是旧版原色；Some 时在旧版原色上乘色温增益（6500 K 恰为旧版原色）。
    pub fn sun_color(&self) -> [f32; 3] {
        match self.sun_kelvin {
            None => SUN_COLOR,
            Some(kelvin) => {
                let tint = kelvin_tint(kelvin);
                [
                    SUN_COLOR[0] * tint[0],
                    SUN_COLOR[1] * tint[1],
                    SUN_COLOR[2] * tint[2],
                ]
            }
        }
    }
    /// 天球旋转带给太阳的方位偏移：只有勾选“方位跟随天球旋转”时才生效。
    /// 天球绕 Y 轴按 yaw 旋转，主光（对象 3）在 `apply` 里也绕 Y 轴转同样的角度。
    pub fn sun_offset(&self) -> f32 {
        if self.linked {
            self.yaw.rem_euclid(360.)
        } else {
            0.
        }
    }
    /// 世界坐标里的实际太阳方位角（度）：方位角加上跟随天球时的旋转偏移，归一到 [0, 360)。
    /// 日光盘显示和拖动的都是这个方向，而不是存盘的相对方位角。
    pub fn sun_azimuth(&self) -> f32 {
        (self.azimuth + self.sun_offset()).rem_euclid(360.)
    }
    /// 主光（对象 3）的旋转：绕 Y 转到实际方位，再绕 X 抬起高度。`apply` 与 `sun_direction` 共用。
    pub fn sun_rotation(&self) -> glam::Quat {
        let yaw = (self.azimuth + self.sun_offset()).to_radians();
        glam::Quat::from_rotation_y(yaw) * glam::Quat::from_rotation_x(-self.elevation.to_radians())
    }
    /// 实际太阳方向：从场景指向太阳的单位向量（+Y 向上，+Z 是方位角 0，+X 是方位角 90）。
    /// 方向直接由主光变换推出（ThreeRT 方向灯沿自身 +Z 照射），所以与 `apply` 提交的光照一致。
    pub fn sun_direction(&self) -> glam::Vec3 {
        self.sun_rotation() * glam::Vec3::Z
    }
    /// 把日光盘上拖到的实际方位写回：跟随天球时存的是相对天球的方位角。
    pub fn set_sun_azimuth(&mut self, azimuth: f32) {
        self.azimuth = (azimuth - self.sun_offset()).rem_euclid(360.);
    }
    pub(crate) fn apply(&self, world: &mut World) -> Result<()> {
        let mut environment = world.environment.clone();
        let tint = self.environment_tint();
        environment.sky = if self.is_studio() {
            tint_gradient(studio_sky(self.ev), tint)
        } else {
            let map = &self.map;
            // 色温只换副本，原始 Panorama 的像素永远不变；None 和 6500 K 走原来的缓冲。
            let rgba = match (self.environment_kelvin, tint) {
                (Some(kelvin), Some(tint)) => tinted_pixels(&map.rgba, kelvin, tint),
                _ => map.rgba.clone(),
            };
            world.set_texture(
                MAP,
                Texture {
                    source: TextureSource::HdrPixels {
                        width: map.width,
                        height: map.height,
                        flip_y: false,
                        rgba,
                    },
                    srgb: false,
                    wrap: true,
                    repeat: [1.; 2],
                    offset: [0.; 2],
                },
            )?;
            Sky::Hdri {
                texture: MAP,
                intensity: self.ev.clamp(-12., 12.).exp2(),
                rotation: self.yaw.to_radians(),
                sky_light_intensity: 1.,
            }
        };
        environment.background = (!self.visible).then_some([0.055, 0.066, 0.086]);
        world.set_environment(environment);
        // HDR 自带的太阳会投光，默认关掉棚拍主灯，避免叠加双重阴影。
        world.set_light(
            3,
            threert_render::desc::Light::Directional {
                color: self.sun_color(),
                intensity: 2.5,
                angular_diameter: self.diameter,
                cast_shadow: true,
                volumetric_scattering: 1.,
                specular_scale: 1.,
            },
        )?;
        world.set_transform(3, glam::Vec3::ZERO, self.sun_rotation(), glam::Vec3::ONE)?;
        world.set_power(3, self.key.max(0.))?;
        Ok(())
    }
}

/// 解析渐变天球（内置影棚的 zenith/horizon/ground）乘色温增益。没有色温时原样返回。
fn tint_gradient(sky: Sky, tint: Option<[f32; 3]>) -> Sky {
    let Some(tint) = tint else { return sky };
    let mut sky = sky;
    if let Sky::Gradient {
        zenith,
        horizon,
        ground,
        ..
    } = &mut sky
    {
        for channel in [zenith, horizon, ground] {
            for (value, gain) in channel.iter_mut().zip(tint) {
                *value = (*value * gain).min(HDR_MAX);
            }
        }
    }
    sky
}

/// 测试用：色温副本实际重新计算的次数。
#[cfg(test)]
static TINT_COMPUTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 天球像素的色温副本：原始像素永不改动，副本始终由原始像素乘一次增益得到，
/// 所以反复设置同一色温不会累积。副本按（原始像素身份, 色温）弱引用缓存，
/// 拖动亮度、旋转、太阳等无关控件不重算大图，缓存也不额外持有任何像素。
fn tinted_pixels(source: &Arc<Vec<[f32; 4]>>, kelvin: f32, tint: [f32; 3]) -> Arc<Vec<[f32; 4]>> {
    struct Cached {
        source: std::sync::Weak<Vec<[f32; 4]>>,
        kelvin: f32,
        pixels: std::sync::Weak<Vec<[f32; 4]>>,
    }
    static CACHE: std::sync::Mutex<Option<Cached>> = std::sync::Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(hit) = cache.as_ref()
        && hit.kelvin.to_bits() == kelvin.to_bits()
        && let Some(old) = hit.source.upgrade()
        && Arc::ptr_eq(&old, source)
        && let Some(pixels) = hit.pixels.upgrade()
    {
        return pixels;
    }
    let pixels: Arc<Vec<[f32; 4]>> = Arc::new(
        source
            .iter()
            .map(|p| {
                [
                    (p[0] * tint[0]).min(HDR_MAX),
                    (p[1] * tint[1]).min(HDR_MAX),
                    (p[2] * tint[2]).min(HDR_MAX),
                    p[3],
                ]
            })
            .collect(),
    );
    #[cfg(test)]
    TINT_COMPUTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *cache = Some(Cached {
        source: Arc::downgrade(source),
        kelvin,
        pixels: Arc::downgrade(&pixels),
    });
    pixels
}

/// 未加载天球时，`trace.rs` 的内置影棚主光固定为
/// `Quat::from_rotation_y(-0.6) * Quat::from_rotation_x(-0.8)`。
/// 首次调节日照盘之前，沿用同一方向，避免打开面板就改变场景。
pub fn studio_sun() -> (f32, f32) {
    ((-0.6f32).to_degrees().rem_euclid(360.), 0.8f32.to_degrees())
}

#[cfg(test)]
#[path = "../tests/unit/environment.rs"]
mod tests;

#[cfg(test)]
mod sun_tests {
    use super::*;

    fn lighting() -> Lighting {
        // 日照盘的数值与方向不读像素；空贴图只用于占位。
        Lighting::new(Panorama {
            name: "日照盘测试".into(),
            width: 0,
            height: 0,
            rgba: Arc::new(Vec::new()),
        })
    }

    #[test]
    fn linked_sun_adds_sky_yaw_and_drag_writes_back_the_relative_azimuth() {
        let mut l = lighting();
        l.yaw = 55.;
        l.azimuth = 315.;
        l.elevation = 45.;
        l.linked = true;
        assert!((l.sun_offset() - 55.).abs() < 1e-4);
        assert!((l.sun_azimuth() - 10.).abs() < 1e-4, "{}", l.sun_azimuth());
        // 把太阳拖到实际方位 10°：存回的是相对天球的 315°。
        l.set_sun_azimuth(10.);
        assert!((l.azimuth - 315.).abs() < 1e-4, "{}", l.azimuth);
        assert!(l.validate().is_ok());
        // 取消跟随：实际方位就是方位角，天球旋转不再带动太阳。
        l.linked = false;
        assert_eq!(l.sun_offset(), 0.);
        assert!((l.sun_azimuth() - 315.).abs() < 1e-4);
        l.set_sun_azimuth(10.);
        assert!((l.azimuth - 10.).abs() < 1e-4, "{}", l.azimuth);
        // 拖到 0° 不写回 360° 之外的值。
        l.set_sun_azimuth(-5.);
        assert!((l.azimuth - 355.).abs() < 1e-4, "{}", l.azimuth);
    }

    #[test]
    fn sun_direction_matches_the_rotation_applied_to_the_key_light() {
        for (azimuth, elevation, linked, yaw) in [
            (315., 45., false, 55.),
            (315., 45., true, 55.),
            (10., 0., true, 0.),
            (90., 90., false, 0.),
            (359., 1., true, 180.),
        ] {
            let mut l = lighting();
            (l.azimuth, l.elevation, l.linked, l.yaw) = (azimuth, elevation, linked, yaw);
            let direction = l.sun_direction();
            let (a, e) = (l.sun_azimuth().to_radians(), elevation.to_radians());
            let expect = glam::Vec3::new(a.sin() * e.cos(), e.sin(), a.cos() * e.cos());
            assert!(
                direction.distance(expect) < 1e-4,
                "{direction:?} ≠ {expect:?}"
            );
            let rotation =
                glam::Quat::from_rotation_y((azimuth + if linked { yaw } else { 0. }).to_radians())
                    * glam::Quat::from_rotation_x(-e);
            assert!((rotation * glam::Vec3::Z).distance(direction) < 1e-4);
            assert!((direction.length() - 1.).abs() < 1e-4);
        }
    }

    #[test]
    fn editable_studio_matches_the_builtin_key_light() {
        let mut l = Lighting::studio();
        assert!(l.is_studio() && l.validate().is_ok() && !l.visible && !l.linked);
        assert_eq!((l.key, l.diameter), (1., 12.));
        let start = l.sun_direction();
        l.set_sun_azimuth(90.);
        assert!(start.distance(l.sun_direction()) > 0.1);
        assert!(l.reset() == Lighting::studio());
        assert_eq!(lighting().reset().key, 0.);
        // 与 trace.rs studio() 的主光变换逐项一致；那边改了，这里会先报出来。
        let (azimuth, elevation) = studio_sun();
        let builtin =
            glam::Quat::from_rotation_y(-0.6) * glam::Quat::from_rotation_x(-0.8) * glam::Vec3::Z;
        let (a, e) = (azimuth.to_radians(), elevation.to_radians());
        let expect = glam::Vec3::new(a.sin() * e.cos(), e.sin(), a.cos() * e.cos());
        assert!(builtin.distance(expect) < 1e-4, "{builtin:?} ≠ {expect:?}");
        assert!((0. ..=360.).contains(&azimuth));
        assert!((0. ..=90.).contains(&elevation));
    }
}
