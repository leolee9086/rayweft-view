//! Environment assets stay linear: a clipped sun cannot light a scene correctly.
use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader};
use std::{path::Path, sync::Arc};
use threert_render::{
    desc::Sky,
    world::{Texture, TextureSource, World},
};

const MAP: u32 = 20;
#[derive(Clone)]
pub struct Panorama {
    pub name: String,
    width: u32,
    height: u32,
    rgba: Arc<Vec<[f32; 4]>>,
}
#[derive(Clone)]
pub struct Lighting {
    pub map: Panorama,
    pub yaw: f32,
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
    pub fn accepts(path: &Path) -> bool {
        path.extension()
            .and_then(|x| x.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("hdr") || s.eq_ignore_ascii_case("exr"))
    }
    pub fn load(path: &Path) -> Result<Self> {
        let reader = ImageReader::open(path)?.with_guessed_format()?;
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
            name: path
                .file_name()
                .context("missing name")?
                .to_string_lossy()
                .into_owned(),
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
