//! 静态灯组或独立全景天空。显式光源取代影棚主灯，不偷偷补光。
mod distribution;
use crate::ies::Profile;
use anyhow::{Context, Result, bail, ensure};
pub use distribution::Distribution;
use glam::{Quat, Vec3};
use serde::Deserialize;
use std::sync::Arc;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use threert_render::{
    desc::Light,
    photometry::Web,
    world::{Kind, World},
};
#[derive(Clone)]
struct Fixture {
    name: String,
    position: Vec3,
    rotation: Quat,
    light: Light,
    distribution: Distribution,
}
#[derive(Clone)]
enum SkySource {
    Sample(crate::environment::Panorama),
    Panorama(crate::environment::Panorama),
}
#[derive(Clone)]
pub struct Rig {
    sky: Option<SkySource>,
    fixtures: Vec<Fixture>,
    pub source: PathBuf,
    pub profiled: usize,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    children: Vec<Node>,
    translation: Option<[f32; 3]>,
    rotation: Option<[f32; 4]>,
    scaling: Option<serde_json::Value>,
    color: Option<[f32; 3]>,
    intensity: Option<f32>,
    irradiance: Option<f32>,
    angular_size: Option<f32>,
    radius: Option<f32>,
    range: Option<f32>,
    inner_angle: Option<f32>,
    outer_angle: Option<f32>,
    profile: Option<String>,
    tilt_degrees: Option<f32>,
    cast_shadow: Option<bool>,
}
#[derive(Deserialize)]
struct Graph {
    graph: Vec<Node>,
}
// Donut 场景允许尾逗号。只在字符串外消除尾逗号，绝不改写原文件。
fn graph(mut bytes: Vec<u8>) -> Result<Graph> {
    let mut quoted = false;
    let mut escape = false;
    let mut comma = None;
    for i in 0..bytes.len() {
        let b = bytes[i];
        if quoted {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                quoted = false;
            }
            continue;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        if matches!(b, b'}' | b']')
            && let Some(j) = comma
        {
            bytes[j] = b' ';
        }
        comma = (b == b',').then_some(i);
        quoted = b == b'"';
    }
    Ok(serde_json::from_slice(&bytes)?)
}
fn positive(n: f32) -> Result<f32> {
    ensure!(n.is_finite() && n >= 0., "光度量或尺寸无效：{n}");
    Ok(n)
}
#[derive(Default)]
struct Builder {
    fixtures: Vec<Fixture>,
    webs: HashMap<(PathBuf, u32), (Web, Arc<Profile>, Distribution)>,
    profiled: usize,
}
impl Node {
    fn lights(&self) -> bool {
        self.kind.ends_with("Light") || self.children.iter().any(Node::lights)
    }
}
impl Builder {
    fn visit(&mut self, n: Node, dir: &Path, parent: Vec3, pose: Quat) -> Result<()> {
        if !n.lights() {
            return Ok(());
        }
        ensure!(
            n.scaling.is_none(),
            "灯组 {} 带有尚未定义的缩放语义",
            n.name
        );
        let q = Quat::from_array(n.rotation.unwrap_or([0., 0., 0., 1.]));
        ensure!(q.is_finite() && q.length_squared() > 0., "无效灯具旋转");
        let rotation = (pose * q.normalize()).normalize();
        let position = parent + pose * Vec3::from(n.translation.unwrap_or_default());
        ensure!(position.is_finite(), "无效灯位");
        if n.kind.ends_with("Light") {
            let color = n.color.unwrap_or([1.; 3]);
            for x in color {
                positive(x)?;
            }
            let cast_shadow = n.cast_shadow.unwrap_or(true);
            let radius = positive(n.radius.unwrap_or(0.))?;
            let range = positive(n.range.unwrap_or(0.))?;
            let cone = match (n.inner_angle, n.outer_angle) {
                (None, None) => None,
                (i, Some(o)) => {
                    let i = i.unwrap_or(o);
                    ensure!(o > 0. && o <= 180. && i >= 0. && i <= o, "内外角无效");
                    Some([i.to_radians(), o.to_radians()])
                }
                _ => bail!("缺少外角"),
            };
            let mut distribution = Distribution::default();
            let light = if let Some(profile) = n.profile {
                ensure!(
                    matches!(
                        n.kind.as_str(),
                        "SpotLight" | "PointLight" | "PhotometricLight"
                    ),
                    "灯具类型不能使用 IES"
                );
                let root = dir.canonicalize()?;
                let path = root
                    .join(&profile)
                    .canonicalize()
                    .with_context(|| format!("灯具 {} 缺少配光 {profile}", n.name))?;
                ensure!(path.starts_with(&root), "配光超出所选目录");
                let tilt = n.tilt_degrees.unwrap_or(0.);
                let key = (path, tilt.to_bits());
                if !self.webs.contains_key(&key) {
                    let p = Profile::open(&key.0, tilt)?;
                    let web = Web::new(p.kind, &p.vertical, &p.horizontal, &p.cd)?;
                    self.webs
                        .insert(key.clone(), (web, Arc::new(p), Distribution::default()));
                }
                let (source, p, standard) = self.webs.get_mut(&key).unwrap();
                let mut web = source.clone();
                let peak = p.peak();
                distribution = if cone.is_some() {
                    Distribution::sample(p, cone)
                } else {
                    if standard.curves.is_empty() {
                        *standard = Distribution::sample(p, None);
                    }
                    standard.clone()
                };
                // 光度灯为坎德拉表乘调光比例；Donut 的 profile 是峰值归一化的形状。
                let intensity = if n.kind == "PhotometricLight" {
                    positive(n.intensity.unwrap_or(1.))?
                } else {
                    let k = positive(n.intensity.context("缺少峰值光强")?)?;
                    if peak == 0. { 0. } else { k / peak }
                };
                if let Some([inner, outer]) = cone {
                    web = web.with_cone(inner, outer)?;
                }
                self.profiled += 1;
                Light::Photometric {
                    color,
                    intensity,
                    radius,
                    range,
                    cast_shadow,
                    web,
                }
            } else {
                match n.kind.as_str() {
                    "DirectionalLight" => Light::Directional {
                        color,
                        cast_shadow,
                        intensity: positive(n.irradiance.context("缺少方向光照度")?)?,
                        angular_diameter: positive(n.angular_size.unwrap_or(0.))?,
                        volumetric_scattering: 1.,
                        specular_scale: 1.,
                    },
                    "PointLight" => Light::Point {
                        color,
                        cast_shadow,
                        intensity: positive(n.intensity.context("缺少光强")?)?,
                        radius,
                        range,
                        volumetric_scattering: 1.,
                        specular_scale: 1.,
                    },
                    "SpotLight" => {
                        let [inner, angle] = cone.context("聚光灯缺少外角")?;
                        Light::Spot {
                            color,
                            cast_shadow,
                            intensity: positive(n.intensity.context("缺少光强")?)?,
                            radius,
                            range,
                            angle,
                            penumbra: 1. - inner / angle,
                            volumetric_scattering: 1.,
                            specular_scale: 1.,
                        }
                    }
                    _ => bail!("不支持的光源类型或缺少配光：{}", n.kind),
                }
            };
            self.fixtures.push(Fixture {
                name: n.name,
                position,
                rotation,
                light,
                distribution,
            });
        }
        for child in n.children {
            self.visit(child, dir, position, rotation)?;
        }
        Ok(())
    }
}
/// 光度表属于文档；渲染对象编号由每次挂接分配，不充当实体身份。
#[derive(bevy_ecs::component::Component)]
pub struct Photometry {
    pub(crate) light: Light,
    distribution: Distribution,
}
pub struct PhotometricLights;
impl cordis::Service for PhotometricLights {
    const NAME: &'static str = "rayweft/scene/photometry";
}
pub struct PhotometryPlugin;
impl cordis::Plugin for PhotometryPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: cordis::Context, _: &()) -> Result<(), Self::ApplyError> {
        let _publication = ctx
            .provide(std::sync::Arc::new(PhotometricLights))
            .map_err(std::io::Error::other)?;
        Ok(())
    }
}
impl PhotometricLights {
    pub fn load(&self, path: &Path) -> Result<Photometry> {
        ensure!(
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("ies")),
            "需要 IES 配光文件"
        );
        let p = Profile::open(path, 0.)?;
        let web = Web::new(p.kind, &p.vertical, &p.horizontal, &p.cd)?;
        Ok(Photometry {
            distribution: Distribution::sample(&p, None),
            light: Light::Photometric {
                color: [1.; 3],
                intensity: 1.,
                radius: 0.,
                range: 0.,
                cast_shadow: true,
                web,
            },
        })
    }
    /// 局部 -Z 出光，默认朝向世界 -Y。解析和光度校验先于任何文档写入。
    pub fn spawn(
        &self,
        w: &mut bevy_ecs::world::World,
        profile: Photometry,
        name: String,
        position: Vec3,
    ) -> Result<bevy_ecs::entity::Entity> {
        Ok(w.spawn(self.bundle(profile, name, position)?).id())
    }

    /// 运行时插入交给文档服务持有实体所有权，启动时仍可直接 spawn。
    pub fn bundle(
        &self,
        profile: Photometry,
        name: String,
        position: Vec3,
    ) -> Result<impl bevy_ecs::bundle::Bundle + use<>> {
        ensure!(position.is_finite(), "无效灯位");
        let local = glam::Mat4::from_rotation_translation(
            Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            position,
        );
        Ok((
            crate::scene::Node {
                source_index: usize::MAX,
                parent: None,
                local,
                global: local,
            },
            crate::native::Label(name.into()),
            crate::transforms::lights::Lamp::new(&profile.light),
            profile.distribution.clone(),
            profile,
        ))
    }
}
impl Rig {
    /// 启动时只解码一次，后续镜头共享同一幅线性全景。
    pub fn panorama(path: &Path) -> Result<Self> {
        Ok(Self {
            sky: Some(SkySource::Panorama(crate::environment::Panorama::load(
                path,
            )?)),
            source: path.to_owned(),
            fixtures: Vec::new(),
            profiled: 0,
        })
    }
    /// 复用后台已解码的线性天球；替换启动天空时仍保留模型外的实体灯和配光。
    pub fn with_panorama(base: Option<&Self>, map: crate::environment::Panorama) -> Self {
        let mut rig = base.cloned().unwrap_or_else(|| Self {
            sky: None,
            fixtures: Vec::new(),
            source: PathBuf::from(&map.name),
            profiled: 0,
        });
        if rig.fixtures.is_empty() {
            rig.source = PathBuf::from(&map.name);
        }
        rig.sky = Some(SkySource::Panorama(map));
        rig
    }
    pub fn open(path: &Path, profiles: &Path) -> Result<Self> {
        let mut b = Builder::default();
        for node in graph(std::fs::read(path)?)?.graph {
            b.visit(node, profiles, Vec3::ZERO, Quat::IDENTITY)?;
        }
        ensure!(!b.fixtures.is_empty(), "未找到灯光节点");
        Ok(Self {
            sky: None,
            source: path.to_owned(),
            fixtures: b.fixtures,
            profiled: b.profiled,
        })
    }
    pub fn with_sample_sky(mut self) -> Result<Self> {
        let f = self
            .fixtures
            .iter_mut()
            .find(|f| matches!(f.light, Light::Directional { .. }))
            .context("RTXDI 天空需要场景方向灯")?;
        if let Light::Directional {
            color,
            angular_diameter,
            intensity,
            ..
        } = &mut f.light
        {
            // FullSample 的程序天空模式将太阳法向照度设为 1。
            *intensity = 1.;
            self.sky = Some(SkySource::Sample(crate::environment::Panorama::sample_sky(
                f.rotation * Vec3::Z,
                Vec3::from(*color),
                *angular_diameter,
            )));
        }
        Ok(self)
    }
    pub fn has_sample_sky(&self) -> bool {
        matches!(self.sky, Some(SkySource::Sample(_)))
    }
    /// 启动参数和在线选择都只解码一次。进入文档后以文档中的编辑值为准。
    pub fn environment(&self) -> Option<crate::environment::Lighting> {
        let (SkySource::Sample(map) | SkySource::Panorama(map)) = self.sky.as_ref()?;
        Some(crate::environment::Lighting::new(map.clone()))
    }
    /// 窗口只让首份文档接管启动天空。后续建场可以复用实体灯，但不能把旧天球带进新文档。
    pub fn split(
        rig: Option<Arc<Self>>,
    ) -> (Option<Arc<Self>>, Option<crate::environment::Lighting>) {
        let Some(rig) = rig else { return (None, None) };
        if rig.sky.is_none() {
            return (Some(rig), None);
        }
        let mut rig = Arc::unwrap_or_clone(rig);
        let lighting = rig.environment();
        rig.sky = None;
        ((!rig.fixtures.is_empty()).then(|| Arc::new(rig)), lighting)
    }
    pub fn sky_kind(&self) -> Option<&'static str> {
        self.sky.as_ref().map(|sky| match sky {
            SkySource::Sample(_) => "rtxdi-full-sample",
            SkySource::Panorama(_) => "panorama",
        })
    }
    pub fn count(&self) -> usize {
        self.fixtures.len()
    }
    pub fn install(&self, w: &mut World) -> Result<()> {
        self.install_with_ids(w).map(drop)
    }
    pub(crate) fn install_with_ids(&self, w: &mut World) -> Result<Vec<(u32, Distribution)>> {
        if let Some(sky) = self.environment() {
            sky.apply(w)?;
        }
        self.install_fixtures(w)
    }
    pub(crate) fn install_fixtures(&self, w: &mut World) -> Result<Vec<(u32, Distribution)>> {
        let mut ids = Vec::with_capacity(self.count());
        let mut id = w.objects.keys().next_back().copied().unwrap_or(0).max(3);
        for f in &self.fixtures {
            id = id.checked_add(1).context("灯具 ID 耗尽")?;
            w.set_object(
                id,
                f.name.clone(),
                None,
                Kind::Light(f.light.clone()),
                true,
                false,
            )?;
            w.set_transform(id, f.position, f.rotation, Vec3::ONE)?;
            ids.push((id, f.distribution.clone()));
        }
        Ok(ids)
    }
}
