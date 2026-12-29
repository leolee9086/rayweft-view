//! 灯光选区的跨进程快照：只带文档数据，不带渲染编号。
//! 粘贴后实体携带 Photometry，走现有动态挂接路径，由渲染器在新文档里分配编号。
use super::{Distribution, Photometry, PhotometrySource};
use crate::transforms::lights::{Kind, Lamp, Values};
use anyhow::{Context, Result, ensure};
use bevy_ecs::entity::Entity;
use bevy_ecs::world::World;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use threert_render::{desc::Light, photometry::Web};

/// 一个灯具的完整文档数据：原始灯具（含配光表、光锥、矩形尺寸与体积散射等
/// 面板不编辑的属性）、面板编辑值与初值、配光图标曲线。位姿由选区里的 Node 携带。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LightData {
    source: SourceLight,
    /// 原始 LM-63 角表与遮罩，仅 IES 光度灯有；跨进程重建 Web 时使用。
    profile: Option<PhotometrySource>,
    kind: Kind,
    initial: Values,
    values: Values,
    distribution: DistributionData,
}

/// `threert_render::desc::Light` 的可序列化镜像。字段一个不少，粘贴不降级。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
enum SourceLight {
    Photometric {
        color: [f32; 3],
        intensity: f32,
        radius: f32,
        range: f32,
        cast_shadow: bool,
    },
    Directional {
        color: [f32; 3],
        cast_shadow: bool,
        intensity: f32,
        angular_diameter: f32,
        volumetric_scattering: f32,
        specular_scale: f32,
    },
    Point {
        color: [f32; 3],
        cast_shadow: bool,
        intensity: f32,
        radius: f32,
        range: f32,
        volumetric_scattering: f32,
        specular_scale: f32,
    },
    Spot {
        color: [f32; 3],
        cast_shadow: bool,
        intensity: f32,
        radius: f32,
        range: f32,
        angle: f32,
        penumbra: f32,
        volumetric_scattering: f32,
        specular_scale: f32,
    },
    Rect {
        color: [f32; 3],
        cast_shadow: bool,
        intensity: f32,
        width: f32,
        height: f32,
        range: f32,
        barn_door_angle: f32,
        volumetric_scattering: f32,
        specular_scale: f32,
        visible: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DistributionData {
    curves: Vec<Vec<[f32; 3]>>,
    peak_cd: f32,
}

fn finite(values: &[f32], what: &str) -> Result<()> {
    ensure!(values.iter().all(|x| x.is_finite()), "{what}应为有限值");
    Ok(())
}

fn non_negative(values: &[f32], what: &str) -> Result<()> {
    ensure!(
        values.iter().all(|x| x.is_finite() && *x >= 0.),
        "{what}应为非负有限值"
    );
    Ok(())
}

/// 编辑值的合法性：与面板 Patch 相同的约束，并保证 Lamp::output 的槽位解包不会落空。
fn validate_values(v: &Values, kind: Kind) -> Result<()> {
    ensure!(
        v.intensity.is_finite() && v.intensity >= 0.,
        "灯光强度应为非负有限值"
    );
    non_negative(&v.color, "灯光颜色")?;
    ensure!(
        v.kelvin
            .is_none_or(|k| k.is_finite() && (1000.0..=15000.0).contains(&k)),
        "灯光色温应为 1000–15000 K"
    );
    ensure!(
        v.emission_color()
            .into_iter()
            .all(|c| (c * v.intensity).is_finite()),
        "光色与强度的乘积超出范围"
    );
    for (label, slot) in [
        ("半径", v.radius),
        ("作用距离", v.range),
        ("角直径", v.angular_diameter),
    ] {
        if let Some(x) = slot {
            ensure!(x.is_finite() && x >= 0., "{label}应为非负有限值");
        }
    }
    ensure!(
        v.angular_diameter.is_none_or(|a| a <= 180.),
        "方向光角直径应在 0–180° 之间"
    );
    let (radius, range, angular) = match kind {
        Kind::Photometric | Kind::Point | Kind::Spot => (true, true, false),
        Kind::Directional => (false, false, true),
        Kind::Rect => (false, true, false),
    };
    ensure!(
        v.radius.is_some() == radius
            && v.range.is_some() == range
            && v.angular_diameter.is_some() == angular,
        "灯具类型与参数槽位不匹配"
    );
    Ok(())
}

impl SourceLight {
    fn of(light: &Light) -> Self {
        match *light {
            Light::Photometric {
                color,
                intensity,
                radius,
                range,
                cast_shadow,
                ..
            } => Self::Photometric {
                color,
                intensity,
                radius,
                range,
                cast_shadow,
            },
            Light::Directional {
                color,
                cast_shadow,
                intensity,
                angular_diameter,
                volumetric_scattering,
                specular_scale,
            } => Self::Directional {
                color,
                cast_shadow,
                intensity,
                angular_diameter,
                volumetric_scattering,
                specular_scale,
            },
            Light::Point {
                color,
                cast_shadow,
                intensity,
                radius,
                range,
                volumetric_scattering,
                specular_scale,
            } => Self::Point {
                color,
                cast_shadow,
                intensity,
                radius,
                range,
                volumetric_scattering,
                specular_scale,
            },
            Light::Spot {
                color,
                cast_shadow,
                intensity,
                radius,
                range,
                angle,
                penumbra,
                volumetric_scattering,
                specular_scale,
            } => Self::Spot {
                color,
                cast_shadow,
                intensity,
                radius,
                range,
                angle,
                penumbra,
                volumetric_scattering,
                specular_scale,
            },
            Light::Rect {
                color,
                cast_shadow,
                intensity,
                width,
                height,
                range,
                barn_door_angle,
                volumetric_scattering,
                specular_scale,
                visible,
            } => Self::Rect {
                color,
                cast_shadow,
                intensity,
                width,
                height,
                range,
                barn_door_angle,
                volumetric_scattering,
                specular_scale,
                visible,
            },
        }
    }

    fn light(&self, web: Option<Web>) -> Result<Light> {
        match self {
            Self::Photometric {
                color,
                intensity,
                radius,
                range,
                cast_shadow,
            } => {
                non_negative(color, "灯光颜色")?;
                non_negative(&[*intensity, *radius, *range], "灯光强度或尺寸")?;
                let web = web.context("光度灯缺少原始配光表，无法重建配光")?;
                Ok(Light::Photometric {
                    color: *color,
                    intensity: *intensity,
                    radius: *radius,
                    range: *range,
                    cast_shadow: *cast_shadow,
                    web,
                })
            }
            Self::Directional {
                color,
                cast_shadow,
                intensity,
                angular_diameter,
                volumetric_scattering,
                specular_scale,
            } => {
                non_negative(color, "灯光颜色")?;
                non_negative(&[*intensity, *angular_diameter], "灯光强度或角直径")?;
                ensure!(*angular_diameter <= 180., "方向光角直径应在 0–180° 之间");
                finite(
                    &[*volumetric_scattering, *specular_scale],
                    "体积散射或镜面比例",
                )?;
                Ok(Light::Directional {
                    color: *color,
                    cast_shadow: *cast_shadow,
                    intensity: *intensity,
                    angular_diameter: *angular_diameter,
                    volumetric_scattering: *volumetric_scattering,
                    specular_scale: *specular_scale,
                })
            }
            Self::Point {
                color,
                cast_shadow,
                intensity,
                radius,
                range,
                volumetric_scattering,
                specular_scale,
            } => {
                non_negative(color, "灯光颜色")?;
                non_negative(&[*intensity, *radius, *range], "灯光强度或尺寸")?;
                finite(
                    &[*volumetric_scattering, *specular_scale],
                    "体积散射或镜面比例",
                )?;
                Ok(Light::Point {
                    color: *color,
                    cast_shadow: *cast_shadow,
                    intensity: *intensity,
                    radius: *radius,
                    range: *range,
                    volumetric_scattering: *volumetric_scattering,
                    specular_scale: *specular_scale,
                })
            }
            Self::Spot {
                color,
                cast_shadow,
                intensity,
                radius,
                range,
                angle,
                penumbra,
                volumetric_scattering,
                specular_scale,
            } => {
                non_negative(color, "灯光颜色")?;
                non_negative(&[*intensity, *radius, *range], "灯光强度或尺寸")?;
                ensure!(
                    angle.is_finite() && *angle > 0. && *angle <= std::f32::consts::PI,
                    "聚光灯外角无效"
                );
                ensure!(
                    penumbra.is_finite() && (0.0..=1.0).contains(penumbra),
                    "聚光灯半影无效"
                );
                finite(
                    &[*volumetric_scattering, *specular_scale],
                    "体积散射或镜面比例",
                )?;
                Ok(Light::Spot {
                    color: *color,
                    cast_shadow: *cast_shadow,
                    intensity: *intensity,
                    radius: *radius,
                    range: *range,
                    angle: *angle,
                    penumbra: *penumbra,
                    volumetric_scattering: *volumetric_scattering,
                    specular_scale: *specular_scale,
                })
            }
            Self::Rect {
                color,
                cast_shadow,
                intensity,
                width,
                height,
                range,
                barn_door_angle,
                volumetric_scattering,
                specular_scale,
                visible,
            } => {
                non_negative(color, "灯光颜色")?;
                non_negative(
                    &[*intensity, *width, *height, *range, *barn_door_angle],
                    "矩形灯强度或尺寸",
                )?;
                finite(
                    &[*volumetric_scattering, *specular_scale],
                    "体积散射或镜面比例",
                )?;
                Ok(Light::Rect {
                    color: *color,
                    cast_shadow: *cast_shadow,
                    intensity: *intensity,
                    width: *width,
                    height: *height,
                    range: *range,
                    barn_door_angle: *barn_door_angle,
                    volumetric_scattering: *volumetric_scattering,
                    specular_scale: *specular_scale,
                    visible: *visible,
                })
            }
        }
    }
}

impl DistributionData {
    fn of(distribution: &Distribution) -> Self {
        Self {
            curves: distribution
                .curves
                .iter()
                .map(|line| line.iter().map(|p| p.to_array()).collect())
                .collect(),
            peak_cd: distribution.peak_cd,
        }
    }

    fn distribution(&self) -> Result<Distribution> {
        ensure!(
            self.peak_cd.is_finite() && self.peak_cd >= 0.,
            "配光峰值无效"
        );
        let mut curves = Vec::with_capacity(self.curves.len());
        for line in &self.curves {
            let mut points = Vec::with_capacity(line.len());
            for p in line {
                ensure!(p.iter().all(|x| x.is_finite()), "配光曲线存在非有限值");
                points.push(Vec3::from_array(*p));
            }
            curves.push(points);
        }
        Ok(Distribution {
            curves: curves.into(),
            peak_cd: self.peak_cd,
        })
    }
}

impl LightData {
    /// 校验快照并重建原始灯具与配光图标；任何不一致都报错，不静默降级。
    fn validated(&self) -> Result<(Light, Distribution)> {
        let profile = match &self.source {
            SourceLight::Photometric { .. } => Some(
                self.profile
                    .as_ref()
                    .context("光度灯缺少原始配光表，无法重建配光")?,
            ),
            _ => {
                ensure!(self.profile.is_none(), "非光度灯不应携带配光表");
                None
            }
        };
        let web = profile.map(PhotometrySource::web).transpose()?;
        let light = self.source.light(web)?;
        ensure!(
            Lamp::new(&light).kind() == self.kind,
            "灯具类型与原始灯具不匹配"
        );
        validate_values(&self.initial, self.kind)?;
        validate_values(&self.values, self.kind)?;
        let distribution = self.distribution.distribution()?;
        Ok((light, distribution))
    }

    /// 把快照装到已有 Node/Label 的实体上。只写文档组件；渲染编号由
    /// attach_photometry/commit_presence 在新文档里分配，不携带源进程绑定。
    pub fn install(self, w: &mut World, id: Entity) -> Result<()> {
        ensure!(
            w.get::<crate::scene::Node>(id).is_some(),
            "粘贴灯具缺少节点"
        );
        ensure!(
            w.get::<crate::native::Label>(id).is_some(),
            "粘贴灯具缺少名称"
        );
        ensure!(w.get::<Lamp>(id).is_none(), "目标实体已有灯具，不能覆盖");
        ensure!(
            w.get::<Photometry>(id).is_none(),
            "目标实体已有配光，不能覆盖"
        );
        ensure!(
            w.get::<crate::trace::RigLight>(id).is_none(),
            "目标实体已有渲染绑定，不能覆盖"
        );
        let (light, distribution) = self.validated()?;
        let profile = self.profile.map(Arc::new);
        let lamp = Lamp::restore(
            self.kind,
            self.initial,
            self.values,
            light.clone(),
            profile.clone(),
        );
        let photometry = Photometry {
            light,
            distribution: distribution.clone(),
            source: profile,
        };
        w.entity_mut(id).insert((lamp, distribution, photometry));
        Ok(())
    }
}

/// 读取实体上的灯光数据。不是灯光返回 None；是灯光但数据不完整则报错，绝不静默丢灯。
pub(crate) fn capture(w: &World, id: Entity) -> Result<Option<LightData>> {
    let lamp = w.get::<Lamp>(id);
    let photometry = w.get::<Photometry>(id);
    let distribution = w.get::<Distribution>(id);
    if lamp.is_none()
        && photometry.is_none()
        && distribution.is_none()
        && w.get::<crate::trace::RigLight>(id).is_none()
    {
        return Ok(None);
    }
    let lamp = lamp.context("灯光缺少参数，无法复制")?;
    let distribution = distribution.context("灯光缺少配光图标，无法复制")?;
    let (light, profile) = match photometry {
        Some(p) => (p.light.clone(), p.source.clone()),
        None => (lamp.source().clone(), lamp.profile().cloned()),
    };
    let profile = match &light {
        Light::Photometric { .. } => Some(profile.context("光度灯缺少原始配光表，无法复制")?),
        _ => {
            ensure!(profile.is_none(), "非光度灯不应携带配光表");
            None
        }
    };
    let data = LightData {
        source: SourceLight::of(&light),
        profile: profile.as_deref().cloned(),
        kind: lamp.kind(),
        initial: lamp.initial(),
        values: lamp.values(),
        distribution: DistributionData::of(distribution),
    };
    // 复制时就校验，粘贴时不会才发现快照缺字段或配光表损坏。
    data.validated()?;
    Ok(Some(data))
}

/// 在同一进程内把灯光组件从来源实体移到目标实体（append 用）。
/// 运行期渲染绑定（RigLight）不随行：目标文档按 Photometry 重新分配编号。
/// 目标实体不存在时不做任何改动，因此没有失败路径；来源不是灯具时只搬运已有的灯光组件。
pub(crate) fn move_components(src: &mut World, from: Entity, dst: &mut World, to: Entity) {
    if dst.get_entity_mut(to).is_err() || src.get_entity_mut(from).is_err() {
        return;
    }
    let lamp = src.entity_mut(from).take::<Lamp>();
    let distribution = src.entity_mut(from).take::<Distribution>();
    let photometry = src.entity_mut(from).take::<Photometry>();
    src.entity_mut(from).remove::<crate::trace::RigLight>();
    let Some(lamp) = lamp else {
        match photometry {
            Some(photometry) => {
                let distribution = distribution.unwrap_or_else(|| photometry.distribution.clone());
                let lamp = Lamp::new(&photometry.light).with_profile(photometry.source.clone());
                dst.entity_mut(to).remove::<crate::trace::RigLight>();
                dst.entity_mut(to).insert((lamp, distribution, photometry));
            }
            None => {
                if let Some(distribution) = distribution {
                    dst.entity_mut(to).insert(distribution);
                }
            }
        }
        return;
    };
    let distribution = distribution.unwrap_or_else(|| {
        photometry
            .as_ref()
            .map(|p| p.distribution.clone())
            .unwrap_or_default()
    });
    // 灯组灯具在文档里没有 Photometry 组件；转成动态挂接数据，渲染器才会分配新编号。
    let photometry = photometry.unwrap_or_else(|| Photometry {
        light: lamp.source().clone(),
        distribution: distribution.clone(),
        source: lamp.profile().cloned(),
    });
    dst.entity_mut(to).remove::<crate::trace::RigLight>();
    dst.entity_mut(to).insert((lamp, distribution, photometry));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ies::Profile;

    fn profile() -> Profile {
        Profile {
            kind: 1,
            vertical: vec![0., 45., 90.],
            horizontal: vec![0., 180.],
            cd: vec![0., 100., 0., 0., 10., 0.],
            tilt_geometry: None,
            lumens_per_lamp: 100.,
            lamps: 1,
            meters: [0.; 3],
        }
    }

    fn table(cone: Option<[f32; 2]>) -> PhotometrySource {
        PhotometrySource::from_profile(&profile(), cone)
    }

    fn pose() -> crate::scene::Node {
        let local = glam::Mat4::from_rotation_translation(
            glam::Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            Vec3::new(1., 2., 3.),
        );
        crate::scene::Node {
            source_index: usize::MAX,
            parent: None,
            local,
            global: local,
        }
    }

    fn target(w: &mut World, name: &str) -> Entity {
        w.spawn((pose(), crate::native::Label(name.into()))).id()
    }

    fn fixture(
        light: &Light,
        distribution: Distribution,
        source: Option<Arc<PhotometrySource>>,
    ) -> (World, Entity) {
        let mut w = World::new();
        let id = target(&mut w, "灯具");
        w.entity_mut(id)
            .insert((Lamp::new(light).with_profile(source), distribution));
        (w, id)
    }

    fn assert_same_light(a: &Light, b: &Light) {
        assert_eq!(SourceLight::of(a), SourceLight::of(b));
        if let (Light::Photometric { web: x, .. }, Light::Photometric { web: y, .. }) = (a, b) {
            assert_eq!(
                format!("{x:?}"),
                format!("{y:?}"),
                "重建的 Web 必须与原始配光网一致"
            );
        }
    }

    fn round_trip(data: &LightData) -> Result<LightData> {
        let json = serde_json::to_string(data)?;
        Ok(serde_json::from_str(&json)?)
    }

    #[test]
    fn rig_fixtures_round_trip_through_json_without_losing_fields() -> Result<()> {
        let p = profile();
        let raw = table(None);
        let web = raw.web()?;
        let cases = [
            Light::Directional {
                color: [0.9, 0.8, 0.7],
                cast_shadow: false,
                intensity: 3.5,
                angular_diameter: 4.5,
                volumetric_scattering: 0.3,
                specular_scale: 0.8,
            },
            Light::Point {
                color: [0.2, 0.4, 0.6],
                cast_shadow: true,
                intensity: 42.,
                radius: 0.05,
                range: 9.,
                volumetric_scattering: 0.6,
                specular_scale: 0.25,
            },
            Light::Spot {
                color: [0.5, 0.5, 0.1],
                cast_shadow: false,
                intensity: 7.,
                radius: 0.02,
                range: 15.,
                angle: 0.7,
                penumbra: 0.4,
                volumetric_scattering: 0.1,
                specular_scale: 0.9,
            },
            Light::Rect {
                color: [0.3, 0.6, 0.9],
                cast_shadow: true,
                intensity: 5.,
                width: 1.2,
                height: 0.4,
                range: 6.,
                barn_door_angle: 60.,
                volumetric_scattering: 0.2,
                specular_scale: 0.7,
                visible: false,
            },
            Light::Photometric {
                color: [1., 0.9, 0.8],
                intensity: 2.,
                radius: 0.01,
                range: 20.,
                cast_shadow: true,
                web: web.clone(),
            },
        ];
        for light in &cases {
            let photometric = matches!(light, Light::Photometric { .. });
            let distribution = if photometric {
                Distribution::sample(&p, None)
            } else {
                Distribution::default()
            };
            let source = if photometric {
                Some(Arc::new(raw.clone()))
            } else {
                None
            };
            let (src, from) = fixture(light, distribution.clone(), source);
            let data = capture(&src, from)?.context("灯具应被捕获")?;
            let data = round_trip(&data)?;
            let mut dst = World::new();
            let to = target(&mut dst, "粘贴");
            data.install(&mut dst, to)?;
            let lamp = dst.get::<Lamp>(to).unwrap();
            let photometry = dst
                .get::<Photometry>(to)
                .expect("粘贴后应走动态 Photometry 挂接");
            let icon = dst.get::<Distribution>(to).expect("粘贴后应保留配光图标");
            assert!(
                dst.get::<crate::trace::RigLight>(to).is_none(),
                "粘贴不携带源进程的渲染编号"
            );
            let original = Lamp::new(light);
            assert_eq!(lamp.kind(), original.kind());
            assert_eq!(lamp.initial(), original.initial());
            assert_eq!(lamp.values(), original.values());
            assert_eq!(icon.peak_cd, distribution.peak_cd);
            assert_eq!(icon.curves.len(), distribution.curves.len());
            for (a, b) in icon.curves.iter().zip(distribution.curves.iter()) {
                assert_eq!(a, b);
            }
            assert_same_light(&lamp.output(&photometry.light)?, light);
        }
        Ok(())
    }

    #[test]
    fn photometric_cone_edits_and_switch_survive_the_clipboard() -> Result<()> {
        let p = profile();
        let raw = table(Some([0.1, 0.3]));
        let web = raw.web()?;
        let light = Light::Photometric {
            color: [0.95, 0.85, 0.75],
            intensity: 2.5,
            radius: 0.02,
            range: 18.,
            cast_shadow: false,
            web,
        };
        let distribution = Distribution::sample(&p, Some([0.1, 0.3]));
        let initial = Lamp::new(&light).initial();
        let values = Values {
            enabled: false,
            intensity: 4.25,
            color: [0.95, 0.85, 0.75],
            kelvin: Some(3200.),
            cast_shadow: true,
            radius: Some(0.03),
            range: Some(24.),
            angular_diameter: None,
        };
        let profile = Arc::new(raw);
        let lamp = Lamp::restore(
            Kind::Photometric,
            initial,
            values,
            light.clone(),
            Some(profile.clone()),
        );
        let mut src = World::new();
        let from = src
            .spawn((
                pose(),
                crate::native::Label("台灯".into()),
                lamp,
                distribution.clone(),
                Photometry {
                    light: light.clone(),
                    distribution: distribution.clone(),
                    source: Some(profile.clone()),
                },
            ))
            .id();
        let data = round_trip(&capture(&src, from)?.context("灯具应被捕获")?)?;
        let mut dst = World::new();
        let to = target(&mut dst, "台灯");
        data.install(&mut dst, to)?;
        let lamp = dst.get::<Lamp>(to).unwrap();
        assert_eq!(lamp.values(), values);
        assert_eq!(lamp.initial(), initial);
        let photometry = dst.get::<Photometry>(to).unwrap();
        assert_same_light(&photometry.light, &light);
        let icon = dst.get::<Distribution>(to).unwrap();
        assert_eq!(icon.peak_cd, distribution.peak_cd);
        assert_eq!(icon.curves.len(), distribution.curves.len());
        // 关闭状态输出强度为 0；重新开启后恢复保存的强度。
        assert!(matches!(
            lamp.output(&photometry.light)?,
            Light::Photometric { intensity, .. } if intensity == 0.
        ));
        let mut enabled = values;
        enabled.enabled = true;
        let on = Lamp::restore(
            Kind::Photometric,
            initial,
            enabled,
            light.clone(),
            Some(profile),
        );
        assert!(matches!(
            on.output(&light)?,
            Light::Photometric { intensity, .. } if (intensity - 4.25).abs() < 1e-6
        ));
        Ok(())
    }

    #[test]
    fn move_components_hands_over_rig_fixture_for_append() -> Result<()> {
        let raw = table(None);
        let light = Light::Photometric {
            color: [1., 1., 1.],
            intensity: 1.5,
            radius: 0.01,
            range: 10.,
            cast_shadow: true,
            web: raw.web()?,
        };
        let distribution = Distribution::sample(&profile(), None);
        let (mut src, from) = fixture(&light, distribution.clone(), Some(Arc::new(raw)));
        let mut dst = World::new();
        let to = target(&mut dst, "追加");
        move_components(&mut src, from, &mut dst, to);
        assert!(src.get::<Lamp>(from).is_none(), "来源不再持有灯具");
        assert!(src.get::<Distribution>(from).is_none());
        let lamp = dst.get::<Lamp>(to).expect("目标获得灯具");
        let photometry = dst.get::<Photometry>(to).expect("目标获得动态挂接数据");
        assert!(dst.get::<crate::trace::RigLight>(to).is_none());
        assert_same_light(&lamp.output(&photometry.light)?, &light);
        assert_eq!(
            dst.get::<Distribution>(to).unwrap().peak_cd,
            distribution.peak_cd
        );
        // 非灯具实体不报错也不产生灯光组件。
        let plain = src
            .spawn((pose(), crate::native::Label("网格".into())))
            .id();
        let plain_to = target(&mut dst, "网格");
        move_components(&mut src, plain, &mut dst, plain_to);
        assert!(dst.get::<Lamp>(plain_to).is_none());
        assert!(dst.get::<Photometry>(plain_to).is_none());
        // 目标不存在时不改动来源。
        let (mut src2, from2) = fixture(&light, distribution.clone(), None);
        let gone = dst.spawn_empty().id();
        dst.despawn(gone);
        move_components(&mut src2, from2, &mut dst, gone);
        assert!(src2.get::<Lamp>(from2).is_some(), "失败路径不能丢灯");
        Ok(())
    }

    #[test]
    fn capture_reports_incomplete_lights_instead_of_dropping_them() -> Result<()> {
        let mut w = World::new();
        let plain = target(&mut w, "网格");
        assert!(capture(&w, plain)?.is_none(), "非灯光实体不产生灯光数据");
        let no_icon = w
            .spawn((
                pose(),
                crate::native::Label("灯".into()),
                Lamp::new(&Light::Point {
                    color: [1.; 3],
                    cast_shadow: true,
                    intensity: 1.,
                    radius: 0.,
                    range: 0.,
                    volumetric_scattering: 1.,
                    specular_scale: 1.,
                }),
            ))
            .id();
        assert!(capture(&w, no_icon).is_err(), "缺少配光图标必须报错");
        let raw = table(None);
        let light = Light::Photometric {
            color: [1.; 3],
            intensity: 1.,
            radius: 0.,
            range: 0.,
            cast_shadow: true,
            web: raw.web()?,
        };
        let no_profile = w
            .spawn((
                pose(),
                crate::native::Label("光度灯".into()),
                Lamp::new(&light),
                Distribution::default(),
            ))
            .id();
        assert!(capture(&w, no_profile).is_err(), "缺少原始配光表必须报错");
        Ok(())
    }

    #[test]
    fn install_rejects_malformed_snapshots_without_writing() -> Result<()> {
        let raw = table(None);
        let light = Light::Photometric {
            color: [1.; 3],
            intensity: 1.,
            radius: 0.,
            range: 0.,
            cast_shadow: true,
            web: raw.web()?,
        };
        let distribution = Distribution::sample(&profile(), None);
        let (src, from) = fixture(&light, distribution, Some(Arc::new(raw)));
        let data = capture(&src, from)?.context("灯具应被捕获")?;
        let mut dst = World::new();
        // 光度灯没有原始配光表：必须拒绝，不能悄悄变成无配光的灯。
        let mut value = serde_json::to_value(&data)?;
        value["profile"] = serde_json::Value::Null;
        let broken: LightData = serde_json::from_value(value)?;
        let to = target(&mut dst, "目标");
        assert!(broken.install(&mut dst, to).is_err());
        assert!(
            dst.get::<Lamp>(to).is_none()
                && dst.get::<Photometry>(to).is_none()
                && dst.get::<Distribution>(to).is_none(),
            "失败不能留下半套灯具"
        );
        // 配光角表与光强数量不符。
        let mut value = serde_json::to_value(&data)?;
        value["profile"]["cd"] = serde_json::json!([0., 100., 0.]);
        let broken: LightData = serde_json::from_value(value)?;
        let to = target(&mut dst, "角表损坏");
        assert!(broken.install(&mut dst, to).is_err());
        assert!(dst.get::<Lamp>(to).is_none());
        // 类型与原始灯具不匹配。
        let mut value = serde_json::to_value(&data)?;
        value["kind"] = serde_json::json!("spot");
        let broken: LightData = serde_json::from_value(value)?;
        let to = target(&mut dst, "类型不符");
        assert!(broken.install(&mut dst, to).is_err());
        assert!(dst.get::<Lamp>(to).is_none());
        // 目标已有灯具时不得覆盖。
        let to = target(&mut dst, "已有灯具");
        data.clone().install(&mut dst, to)?;
        // 缺少 Node/Label 的实体不是粘贴目标。
        let bare = dst.spawn_empty().id();
        assert!(data.clone().install(&mut dst, bare).is_err());
        assert!(data.install(&mut dst, to).is_err());
        Ok(())
    }

    #[test]
    fn light_data_is_send_and_json_serializable() {
        fn assert_send<T: Send>() {}
        assert_send::<LightData>();
        let values = Values {
            enabled: true,
            intensity: 1.,
            color: [1.; 3],
            kelvin: None,
            cast_shadow: true,
            radius: None,
            range: None,
            angular_diameter: Some(0.5),
        };
        let data = LightData {
            source: SourceLight::Directional {
                color: [1.; 3],
                cast_shadow: true,
                intensity: 1.,
                angular_diameter: 0.5,
                volumetric_scattering: 1.,
                specular_scale: 1.,
            },
            profile: None,
            kind: Kind::Directional,
            initial: values,
            values,
            distribution: DistributionData {
                curves: vec![],
                peak_cd: 0.,
            },
        };
        let json = serde_json::to_string(&data).unwrap();
        let back: LightData = serde_json::from_str(&json).unwrap();
        assert!(back.profile.is_none());
        assert_eq!(back.kind, Kind::Directional);
    }
}
