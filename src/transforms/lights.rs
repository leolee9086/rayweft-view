//! 灯光参数是文档数据。渲染编号、原始 IES 采样表和灯光的位姿均不进入编辑历史。
use super::{Entry, History, Node, Transforms};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Component, Entity, World};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use threert_render::desc::Light;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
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
#[path = "../../tests/unit/transforms/lights.rs"]
mod tests;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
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
/// 灯具色温直接用它当发射色；太阳与环境色温（`environment::kelvin_tint`）再用它按 6500 K 白点归一。
pub(crate) fn blackbody(k: f32) -> [f32; 3] {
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
    /// 相对强度档位；1 档加倍，-1 档减半。不会改变相机曝光。
    Exposure {
        stops: f32,
    },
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
    /// 未应用面板编辑的原始灯具。配光表、光锥、矩形尺寸与体积散射等面板不编辑的
    /// 属性由它保留；编辑只改 values。
    source: Light,
    /// 原始 IES 角表，仅用于跨进程重建 Web，不参与渲染。
    profile: Option<Arc<crate::light_rig::PhotometrySource>>,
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
            source: source.clone(),
            profile: None,
        }
    }
    /// 绑定原始 IES 角表；非 IES 灯具保持 None。
    pub(crate) fn with_profile(
        mut self,
        profile: Option<Arc<crate::light_rig::PhotometrySource>>,
    ) -> Self {
        self.profile = profile;
        self
    }
    /// 从跨进程快照恢复：类型、初值与编辑值原样保留，不重新推导。
    pub(crate) fn restore(
        kind: Kind,
        initial: Values,
        values: Values,
        source: Light,
        profile: Option<Arc<crate::light_rig::PhotometrySource>>,
    ) -> Self {
        Self {
            kind,
            initial,
            values,
            source,
            profile,
        }
    }
    pub(crate) fn source(&self) -> &Light {
        &self.source
    }
    pub(crate) fn profile(&self) -> Option<&Arc<crate::light_rig::PhotometrySource>> {
        self.profile.as_ref()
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

/// 一次连续调节的身份。面板松手即丢弃，脚本和单击操作不共享此身份。
/// 它不是文档锁：每次采样都独立发布，失焦、关窗无需补发结束命令。
#[derive(Clone, Default)]
pub struct Adjustment(Arc<()>);

impl Adjustment {
    pub fn set(
        &self,
        target: super::operation::Target,
        patch: Patch,
    ) -> super::operation::Operation {
        Edit::Set(patch).operation(target, Some(self.clone()))
    }
}

#[derive(Clone)]
pub(super) struct Change {
    gesture: Option<Adjustment>,
    id: Entity,
    before: Values,
    after: Values,
}
impl Change {
    // 只有已经成功同步到渲染器的相邻采样才能合并。其他编辑或切灯自然断开。
    fn record(self, w: &mut World) {
        let mut h = w.resource_mut::<History>();
        if h.redo.is_empty()
            && let Some(gesture) = &self.gesture
            && let Some(Entry::Light(last)) = h.undo.last_mut()
            && last.id == self.id
            && last.after == self.before
            && last
                .gesture
                .as_ref()
                .is_some_and(|g| Arc::ptr_eq(&g.0, &gesture.0))
        {
            if last.before == self.after {
                h.undo.pop();
            } else {
                Arc::make_mut(last).after = self.after;
            }
            return;
        }
        History::push(w, Entry::Light(Arc::new(self)));
    }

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
        self.apply_light(w, id, edit, None, sync)
    }

    fn apply_light(
        &self,
        w: &mut World,
        id: Entity,
        edit: Edit,
        gesture: Option<Adjustment>,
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
            Edit::Exposure { stops } => {
                ensure!(stops.is_finite(), "强度档位必须是有限值");
                // 用双精度算中间倍率，避免 2^128 先溢出而误拒绝原本可表示的小灯。
                let intensity = if before.intensity == 0.0 {
                    0.0
                } else {
                    (f64::from(before.intensity) * f64::from(stops).exp2()) as f32
                };
                ensure!(
                    before.intensity == 0.0 || intensity > 0.0,
                    "调档后的强度下溢"
                );
                before.patched(Patch {
                    intensity: Some(intensity),
                    ..Default::default()
                })?
            }
        };
        if before == after {
            return Ok((0, false));
        }
        let edit = Change {
            id,
            before,
            after,
            gesture,
        };
        edit.apply(w, true)?;
        match sync(w, id) {
            Ok(status) => {
                edit.record(w);
                Ok(status)
            }
            Err(e) => {
                edit.apply(w, false)?;
                Err(e)
            }
        }
    }
}

/// 同一份只读快照供检查器与命令使用，不复制配光曲线本身。
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Snapshot {
    pub kind: Kind,
    pub unit: &'static str,
    pub values: Values,
    pub initial: Values,
    pub emission_color: [f32; 3],
    pub profile_curves: usize,
    pub peak_cd: Option<f32>,
}

impl Snapshot {
    pub fn read(w: &World, id: Entity) -> Option<Self> {
        let lamp = w.get::<Lamp>(id)?;
        let web = w.get::<crate::light_rig::Distribution>(id);
        Some(Self {
            kind: lamp.kind(),
            unit: lamp.kind().unit(),
            values: lamp.values(),
            initial: lamp.initial(),
            emission_color: lamp.values().emission_color(),
            profile_curves: web.map_or(0, |d| d.curves.len()),
            peak_cd: web.map(|d| d.peak_cd),
        })
    }
}

impl Edit {
    pub fn on(self, target: super::operation::Target) -> super::operation::Operation {
        self.operation(target, None)
    }

    fn operation(
        self,
        target: super::operation::Target,
        gesture: Option<Adjustment>,
    ) -> super::operation::Operation {
        super::operation::Operation::new(target, move |api, w, id, publish| {
            api.apply_light(w, id, self, gesture, |w, id| {
                publish(w, super::SceneChange::Light(id))
            })
        })
    }
}
