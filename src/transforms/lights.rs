//! 灯光参数是文档数据。渲染编号、原始 IES 采样表和灯光的位姿均不进入编辑历史。
use super::{Entry, History, Node, Transforms};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Component, Entity, World};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use threert_render::desc::Light;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Photometric,
    Directional,
    Point,
    Spot,
    Rect,
}
impl Kind {
    pub fn unit(self) -> &'static str {
        match self {
            Self::Photometric => "×",
            Self::Directional => "lx",
            Self::Point | Self::Spot => "cd",
            Self::Rect => "cd/m²",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transforms::SceneChange;
    #[test]
    fn temperature_preserves_luminance() {
        for k in [1000., 2700., 4000., 6500., 9000., 15000.] {
            let [r, g, b] = blackbody(k);
            assert!((r * 0.2126729 + g * 0.7151522 + b * 0.072175 - 1.).abs() < 1e-5);
            assert!(r >= 0. && g >= 0. && b >= 0.);
            if k <= 2700. {
                assert!(r > b * 4.);
            }
            if k >= 9000. {
                assert!(b > r);
            }
        }
    }
    #[test]
    fn lamp_history_and_failure() -> Result<()> {
        let src = Light::Point {
            color: [0.8, 0.5, 0.2],
            intensity: 100.,
            cast_shadow: true,
            radius: 0.,
            range: 0.,
            volumetric_scattering: 0.3,
            specular_scale: 0.8,
        };
        let mut w = World::new();
        let id = Transforms.group(&mut w, None, "灯具")?;
        w.entity_mut(id).insert(Lamp::new(&src));
        let edit = Edit::Set(Patch {
            kelvin: Some(2700.),
            intensity: Some(200.),
            ..Default::default()
        });
        let err = |_: &mut World, _| anyhow::bail!("模拟拒绝更新");
        assert!(Transforms.edit_light(&mut w, id, edit, err).is_err());
        assert!(!w.get::<Lamp>(id).unwrap().changed());
        let ok = |_: &mut World, _| Ok((1, false));
        Transforms.edit_light(&mut w, id, edit, ok)?;
        assert_eq!(Transforms.edit_light(&mut w, id, edit, ok)?, (0, false));
        assert!(
            Transforms
                .edit_light(
                    &mut w,
                    id,
                    Edit::Set(Patch {
                        angular_diameter: Some(3.),
                        ..Default::default()
                    }),
                    ok
                )
                .is_err()
        );
        assert!(
            Transforms
                .replay_with(&mut w, false, |_, _| Err::<(), _>(anyhow::anyhow!(
                    "拒绝撤销"
                )))
                .is_err()
        );
        let lamp = w.get::<Lamp>(id).unwrap();
        assert!(matches!(
            lamp.output(&src)?,
            Light::Point {
                intensity: 200.,
                specular_scale: 0.8,
                ..
            }
        ));
        let publish = |_: &mut World, s| {
            assert!(matches!(s,SceneChange::Light(e) if e==id));
            Ok(())
        };
        Transforms.replay_with(&mut w, false, publish)?;
        assert!(!w.get::<Lamp>(id).unwrap().changed());
        Transforms.replay_with(&mut w, true, publish)?;
        assert_eq!(w.get::<Lamp>(id).unwrap().values().kelvin, Some(2700.));
        Transforms.edit_light(&mut w, id, Edit::Reset, ok)?;
        assert!(!w.get::<Lamp>(id).unwrap().changed());
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
pub struct Values {
    pub enabled: bool,
    pub intensity: f32,
    /// 原始或自定义的线性 RGB。切到色温模式仍保留，切回来不丢色。
    pub color: [f32; 3],
    pub kelvin: Option<f32>,
    pub cast_shadow: bool,
    pub radius: Option<f32>,
    pub range: Option<f32>,
    pub angular_diameter: Option<f32>,
}

/// Krystek (1985) 的 CIE 1960 uv 普朗克轨迹近似，适用 1000–15000 K。
/// 与 ThreeRT post 中同一条轨迹一致，但这里算发射色，不能给镜头套反向白平衡。
/// uv → XYZ (Y=1) → 线性 sRGB。低色温超出色域时裁负并重新归一到单位亮度。
fn blackbody(k: f32) -> [f32; 3] {
    let t = f64::from(k);
    let u = (0.860117757 + 1.54118254e-4 * t + 1.28641212e-7 * t * t)
        / (1.0 + 8.42420235e-4 * t + 7.08145163e-7 * t * t);
    let v = (0.317398726 + 4.22806245e-5 * t + 4.20481691e-8 * t * t)
        / (1.0 - 2.89741816e-5 * t + 1.61456053e-7 * t * t);
    let x = 1.5 * u / v;
    let z = (4.0 - u - 10.0 * v) / (2.0 * v);
    let rgb = [
        3.2404542 * x - 1.5371385 - 0.4985314 * z,
        -0.9692660 * x + 1.8760108 + 0.0415560 * z,
        0.0556434 * x - 0.2040259 + 1.0572252 * z,
    ]
    .map(|c| c.max(0.0));
    let y = 0.2126729 * rgb[0] + 0.7151522 * rgb[1] + 0.0721750 * rgb[2];
    rgb.map(|c| (c / y) as f32)
}

#[derive(Clone, Copy, Default, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub enabled: Option<bool>,
    /// IES 配光倍率，方向光 lx，点光和聚光 cd。
    pub intensity: Option<f32>,
    /// 线性 RGB，同时切回颜色模式。与 kelvin 互斥。
    pub color: Option<[f32; 3]>,
    /// 1000–15000 K。
    pub kelvin: Option<f32>,
    pub cast_shadow: Option<bool>,
    /// 发光半径，米。
    pub radius: Option<f32>,
    /// 截止距离，米；0 为无限。
    pub range: Option<f32>,
    /// 方向光角直径，度。
    pub angular_diameter: Option<f32>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Set(Patch),
    Reset,
}

impl Values {
    pub fn emission_color(&self) -> [f32; 3] {
        self.kelvin.map_or(self.color, blackbody)
    }

    fn patched(mut self, p: Patch) -> Result<Self> {
        fn valid(v: f32) -> bool {
            v.is_finite() && v >= 0.
        }
        ensure!(
            p.color.is_none() || p.kelvin.is_none(),
            "颜色和色温只能选一种"
        );
        if let Some(rgb) = p.color {
            ensure!(rgb.into_iter().all(valid), "颜色需要非负、有限的线性 RGB");
            self.color = rgb;
            self.kelvin = None;
        }
        if let Some(k) = p.kelvin {
            ensure!((1000.0..=15000.0).contains(&k), "色温应为 1000–15000 K");
            self.kelvin = Some(k);
        }
        if let Some(value) = p.intensity {
            ensure!(valid(value), "强度应为非负有限值");
            self.intensity = value;
        }
        ensure!(
            self.emission_color()
                .into_iter()
                .all(|c| (c * self.intensity).is_finite()),
            "光色与强度的乘积超出范围"
        );
        self.enabled = p.enabled.unwrap_or(self.enabled);
        self.cast_shadow = p.cast_shadow.unwrap_or(self.cast_shadow);
        for (label, slot, next) in [
            ("半径", &mut self.radius, p.radius),
            ("作用距离", &mut self.range, p.range),
            ("角直径", &mut self.angular_diameter, p.angular_diameter),
        ] {
            if let Some(value) = next {
                ensure!(slot.is_some(), "该光源不支持{label}");
                ensure!(valid(value), "{label}应为非负有限值");
                *slot = Some(value);
            }
        }
        ensure!(
            p.angular_diameter.is_none_or(|a| a <= 180.),
            "方向光角直径应在 0–180° 之间"
        );
        Ok(self)
    }
}

#[derive(Component)]
pub struct Lamp {
    kind: Kind,
    initial: Values,
    values: Values,
}

impl Lamp {
    pub fn new(source: &Light) -> Self {
        let (kind, color, intensity, cast_shadow, radius, range, angular_diameter) = match *source {
            Light::Photometric {
                color,
                intensity,
                cast_shadow,
                radius,
                range,
                ..
            } => (
                Kind::Photometric,
                color,
                intensity,
                cast_shadow,
                Some(radius),
                Some(range),
                None,
            ),
            Light::Point {
                color,
                intensity,
                cast_shadow,
                radius,
                range,
                ..
            } => (
                Kind::Point,
                color,
                intensity,
                cast_shadow,
                Some(radius),
                Some(range),
                None,
            ),
            Light::Spot {
                color,
                intensity,
                cast_shadow,
                radius,
                range,
                ..
            } => (
                Kind::Spot,
                color,
                intensity,
                cast_shadow,
                Some(radius),
                Some(range),
                None,
            ),
            Light::Directional {
                color,
                intensity,
                cast_shadow,
                angular_diameter,
                ..
            } => (
                Kind::Directional,
                color,
                intensity,
                cast_shadow,
                None,
                None,
                Some(angular_diameter),
            ),
            Light::Rect {
                color,
                intensity,
                cast_shadow,
                range,
                ..
            } => (
                Kind::Rect,
                color,
                intensity,
                cast_shadow,
                None,
                Some(range),
                None,
            ),
        };
        let values = Values {
            enabled: true,
            color,
            intensity,
            cast_shadow,
            radius,
            range,
            angular_diameter,
            kelvin: None,
        };
        Self {
            kind,
            initial: values,
            values,
        }
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn values(&self) -> Values {
        self.values
    }
    pub fn initial(&self) -> Values {
        self.initial
    }
    pub fn changed(&self) -> bool {
        self.values != self.initial
    }

    /// 以 ThreeRT 原有灯具为模板，只替换面板控制的属性。IES 光度表、聚光锥、
    /// 体积散射和矩形尺寸保留导入值，不把灯具改写成简化点光源。
    pub(crate) fn output(&self, source: &Light) -> Result<Light> {
        ensure!(Self::new(source).kind == self.kind, "灯具类型与绑定不匹配");
        let v = self.values;
        let mut light = source.clone();
        let (color, intensity, cast_shadow) = match &mut light {
            Light::Photometric {
                color,
                intensity,
                cast_shadow,
                radius,
                range,
                ..
            }
            | Light::Point {
                color,
                intensity,
                cast_shadow,
                radius,
                range,
                ..
            }
            | Light::Spot {
                color,
                intensity,
                cast_shadow,
                radius,
                range,
                ..
            } => {
                *radius = v.radius.unwrap();
                *range = v.range.unwrap();
                (color, intensity, cast_shadow)
            }
            Light::Directional {
                color,
                intensity,
                cast_shadow,
                angular_diameter,
                ..
            } => {
                *angular_diameter = v.angular_diameter.unwrap();
                (color, intensity, cast_shadow)
            }
            Light::Rect {
                color,
                intensity,
                cast_shadow,
                range,
                ..
            } => {
                *range = v.range.unwrap();
                (color, intensity, cast_shadow)
            }
        };
        *color = v.emission_color();
        *intensity = if v.enabled { v.intensity } else { 0. };
        *cast_shadow = v.cast_shadow;
        Ok(light)
    }
}

pub(super) struct Change {
    id: Entity,
    before: Values,
    after: Values,
}
impl Change {
    pub(super) fn apply(&self, w: &mut World, forward: bool) -> Result<Entity> {
        let (from, to) = if forward {
            (self.before, self.after)
        } else {
            (self.after, self.before)
        };
        ensure!(w.get::<Node>(self.id).is_some(), "灯具已移除");
        let mut lamp = w.get_mut::<Lamp>(self.id).context("灯具已失效")?;
        ensure!(lamp.values == from, "灯光已被其他操作修改");
        lamp.values = to;
        Ok(self.id)
    }
}

impl Transforms {
    /// 面板与命令共用一个原子步骤，成功后才截断重做分支。
    pub fn edit_light(
        &self,
        w: &mut World,
        id: Entity,
        edit: Edit,
        sync: impl FnOnce(&mut World, Entity) -> Result<(usize, bool)>,
    ) -> Result<(usize, bool)> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动或预览");
        let lamp = w.get::<Lamp>(id).context("请选择灯光实体")?;
        ensure!(w.get::<Node>(id).is_some(), "灯具已移除");
        let before = lamp.values;
        let after = match edit {
            Edit::Reset => lamp.initial,
            Edit::Set(p) => before.patched(p)?,
        };
        if before == after {
            return Ok((0, false));
        }
        let edit = Arc::new(Change { id, before, after });
        edit.apply(w, true)?;
        match sync(w, id) {
            Ok(status) => {
                History::push(w, Entry::Light(edit));
                Ok(status)
            }
            Err(e) => {
                edit.apply(w, false)?;
                Err(e)
            }
        }
    }
}
