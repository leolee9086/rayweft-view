//! 插件贡献场景标记、三维手柄与输入约束。以按下时的世界枢轴和基姿对总量求值。
pub mod markers;
use crate::transforms::{PivotMode, Transforms};
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::prelude::{Resource, World};
use cordis::{Context, Plugin, Service};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};
type Rule = Arc<dyn Fn([f32; 3]) -> Result<[f32; 3]> + Send + Sync>;
pub struct Gizmos {
    api: Arc<Transforms>,
    rules: RwLock<Registry>,
    markers: RwLock<markers::Providers>,
    next: AtomicU64,
}
impl Service for Gizmos {
    const NAME: &'static str = "rayweft/editor/gizmos";
}
pub struct GizmoPlugin;
impl Plugin for GizmoPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let api = ctx
            .try_service::<Transforms>()
            .map_err(std::io::Error::other)?;
        let _published = ctx
            .provide(Arc::new(Gizmos {
                api,
                rules: Default::default(),
                markers: Default::default(),
                next: AtomicU64::new(1),
            }))
            .map_err(std::io::Error::other)?;
        Ok(())
    }
}
/// 标准手柄也是普通贡献者，可独立卸载。
pub struct TranslationHandles;
impl Plugin for TranslationHandles {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let api = ctx.try_service::<Gizmos>().map_err(std::io::Error::other)?;
        for (spec, mask) in Self::specs() {
            api.register_handle(&ctx, spec, move |d| {
                Ok(std::array::from_fn(|i| {
                    if mask & (1 << i) != 0 { d[i] } else { 0. }
                }))
            })
            .map_err(std::io::Error::other)?;
        }
        Ok(())
    }
}
/// 旋转与缩放也是普通插件，卸载后只保留已开始的手势。
pub struct AffineHandles;
impl Plugin for AffineHandles {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let api = ctx.try_service::<Gizmos>().map_err(std::io::Error::other)?;
        for (i, (name, rgb)) in [
            ("x", [239, 56, 53]),
            ("y", [121, 218, 32]),
            ("z", [28, 143, 255]),
        ]
        .into_iter()
        .enumerate()
        {
            let axis = glam::Vec3::AXES[i].to_array();
            for (prefix, shape, identity) in [
                ("rotate", Shape3::Ring(axis), 0.),
                ("scale", Shape3::Scale(axis), 1.),
            ] {
                let spec = HandleSpec::new(&format!("{prefix}_{name}"), shape, rgb, 92.);
                api.register_handle(&ctx, spec, move |raw| {
                    let mut projected = [identity; 3];
                    projected[i] = raw[i];
                    Ok(projected)
                })
                .map_err(std::io::Error::other)?;
            }
        }
        api.register_handle(
            &ctx,
            HandleSpec::new("scale", Shape3::Uniform, [245; 3], 8.),
            |v| Ok([v[0]; 3]),
        )
        .map_err(std::io::Error::other)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Move,
    Rotate,
    Scale,
}
impl Mode {
    pub fn identity(self) -> [f32; 3] {
        if self == Self::Scale {
            [1.; 3]
        } else {
            [0.; 3]
        }
    }
    fn delta(self, pivot: [f32; 3], value: [f32; 3]) -> Result<glam::Mat4> {
        let mut edit = crate::transforms::WorldEdit {
            pivot: Some(pivot),
            ..Default::default()
        };
        match self {
            Self::Move => edit.translation = Some(value),
            Self::Rotate => edit.rotate_deg = Some(value),
            Self::Scale => edit.scale_by = Some(value),
        }
        edit.matrix()
    }
}
enum Motion {
    Pose(Rule),
    Boundary,
}

/// 命中属于具体文档的一帧；投影不保留 World 借用。
#[derive(Clone, Copy)]
pub struct BoundaryStart {
    pub world: bevy_ecs::world::WorldId,
    pub marker: markers::BoxMarker,
    pub grip: crate::transforms::clips::Grip,
    pub anchor: [f32; 3],
}

#[derive(Resource, serde::Serialize)]
pub struct Gesture {
    pub session: Option<String>,
    pub entities: Vec<String>,
    pub constraint: String,
    pub offset: [f32; 3],
    pub mode: Mode,
    pub pivot: [f32; 3],
    #[serde(skip)]
    motion: Motion,
}
/// 插件以世界向量声明约束几何；视口投影、拾取和拖动共用同一份描述。
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape3 {
    Arrow([f32; 3]),
    Plane { u: [f32; 3], v: [f32; 3] },
    Center,
    Ring([f32; 3]),
    Scale([f32; 3]),
    Uniform,
}
impl Shape3 {
    pub fn mode(self) -> Mode {
        match self {
            Self::Ring(_) => Mode::Rotate,
            Self::Scale(_) | Self::Uniform => Mode::Scale,
            _ => Mode::Move,
        }
    }
}
#[derive(Clone, Debug, serde::Serialize)]
pub struct HandleSpec {
    pub name: String,
    pub shape: Shape3,
    pub rgb: [u8; 3],
    pub size: f32,
}
impl HandleSpec {
    pub fn new(name: &str, shape: Shape3, rgb: [u8; 3], size: f32) -> Self {
        Self {
            name: name.into(),
            shape,
            rgb,
            size,
        }
    }
    fn validate(&self) -> Result<()> {
        let unit = |a: [f32; 3]| glam::Vec3::from(a).is_normalized();
        ensure!(self.size.is_finite() && self.size > 0., "手柄大小无效");
        ensure!(
            match self.shape {
                Shape3::Arrow(a) | Shape3::Ring(a) | Shape3::Scale(a) => unit(a),
                Shape3::Plane { u, v } =>
                    unit(u) && unit(v) && glam::Vec3::from(u).dot(v.into()).abs() < 1e-5,
                Shape3::Center | Shape3::Uniform => true,
            },
            "手柄需要正交单位向量"
        );
        Ok(())
    }
}
#[derive(Default)]
struct Registry {
    entries: BTreeMap<String, (Rule, Option<HandleSpec>)>,
    handles: Arc<[HandleSpec]>,
}
impl Registry {
    fn rebuild(&mut self) {
        self.handles = self
            .entries
            .values()
            .filter_map(|(_, h)| h.clone())
            .collect();
    }
}
impl TranslationHandles {
    pub fn specs() -> [(HandleSpec, u8); 7] {
        let [x, y, z] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        use Shape3::*;
        [
            (HandleSpec::new("x", Arrow(x), [239, 56, 53], 92.), 1),
            (HandleSpec::new("y", Arrow(y), [121, 218, 32], 92.), 2),
            (HandleSpec::new("z", Arrow(z), [28, 143, 255], 92.), 4),
            (
                HandleSpec::new("xy", Plane { u: x, v: y }, [255, 208, 18], 92.),
                3,
            ),
            (
                HandleSpec::new("xz", Plane { u: z, v: x }, [230, 24, 165], 92.),
                5,
            ),
            (
                HandleSpec::new("yz", Plane { u: y, v: z }, [0, 221, 230], 92.),
                6,
            ),
            (HandleSpec::new("free", Center, [235; 3], 7.), 7),
        ]
    }
}
impl Gizmos {
    pub fn handles(&self) -> Arc<[HandleSpec]> {
        self.rules.read().unwrap().handles.clone()
    }
    pub fn register_handle(
        self: &Arc<Self>,
        ctx: &Context,
        spec: HandleSpec,
        rule: impl Fn([f32; 3]) -> Result<[f32; 3]> + Send + Sync + 'static,
    ) -> Result<()> {
        spec.validate()?;
        self.add(ctx, &spec.name.clone(), Some(spec), Arc::new(rule))
    }
    pub fn register(
        self: &Arc<Self>,
        ctx: &Context,
        name: &str,
        rule: impl Fn([f32; 3]) -> Result<[f32; 3]> + Send + Sync + 'static,
    ) -> Result<()> {
        self.add(ctx, name, None, Arc::new(rule))
    }
    fn add(
        self: &Arc<Self>,
        ctx: &Context,
        name: &str,
        handle: Option<HandleSpec>,
        rule: Rule,
    ) -> Result<()> {
        ensure!(!name.trim().is_empty(), "约束名为空");
        let name = name.to_owned();
        let weak = Arc::downgrade(self);
        let mut rules = self.rules.write().unwrap();
        ensure!(!rules.entries.contains_key(&name), "约束已注册：{name}");
        let key = name.clone();
        ctx.effect_sync(move || {
            if let Some(api) = weak.upgrade() {
                let mut reg = api.rules.write().unwrap();
                reg.entries.remove(&key);
                reg.rebuild();
            }
        })?;
        rules.entries.insert(name, (rule, handle));
        rules.rebuild();
        Ok(())
    }
    pub fn names(&self) -> Vec<String> {
        self.rules.read().unwrap().entries.keys().cloned().collect()
    }
    fn snapshot(&self, name: &str) -> Result<(Rule, Mode)> {
        self.rules
            .read()
            .unwrap()
            .entries
            .get(name)
            .map(|(rule, spec)| {
                (
                    rule.clone(),
                    spec.as_ref().map_or(Mode::Move, |s| s.shape.mode()),
                )
            })
            .context("约束未注册或已卸载")
    }
    pub fn begin(
        &self,
        w: &mut World,
        entities: Vec<String>,
        constraint: String,
        remote: bool,
        pivot: Option<[f32; 3]>,
    ) -> Result<()> {
        self.begin_with_pivot(w, entities, constraint, remote, pivot, PivotMode::Fixed)
    }

    pub fn begin_boundary(&self, w: &mut World, start: BoundaryStart) -> Result<()> {
        ensure!(w.id() == start.world, "文档已切换");
        ensure!(!w.contains_resource::<Gesture>(), "已有拖动会话");
        let b = start.marker;
        self.api
            .begin_boundary(w, b.entity, b.shape, b.transform, start.grip)?;
        w.insert_resource(Gesture {
            session: None,
            entities: vec![b.entity.to_bits().to_string()],
            constraint: "clip_bounds".into(),
            offset: [0.; 3],
            pivot: start.anchor,
            mode: Mode::Move,
            motion: Motion::Boundary,
        });
        Ok(())
    }

    pub fn begin_with_pivot(
        &self,
        w: &mut World,
        entities: Vec<String>,
        constraint: String,
        remote: bool,
        pivot: Option<[f32; 3]>,
        pivot_mode: PivotMode,
    ) -> Result<()> {
        pivot_mode.validate(pivot)?;
        ensure!(!entities.is_empty(), "请至少选择一个实体");
        ensure!(!w.contains_resource::<Gesture>(), "已有拖动会话");
        let (rule, mode) = self.snapshot(&constraint)?;
        let ids = self.api.resolve_selection(w, &entities)?;
        let pivot = match pivot_mode {
            PivotMode::SelectionCenter => self.api.begin_centered(w, &ids)?,
            PivotMode::Fixed => {
                let p = pivot.unwrap_or_else(|| {
                    w.get::<crate::scene::Node>(ids[0])
                        .unwrap()
                        .global
                        .w_axis
                        .truncate()
                        .to_array()
                });
                ensure!(p.iter().all(|x| x.is_finite()), "枢轴必须有限");
                self.api.begin_world(w, &ids)?;
                p
            }
        };
        let session = remote.then(|| self.next.fetch_add(1, Ordering::Relaxed).to_string());
        w.insert_resource(Gesture {
            session,
            entities,
            constraint,
            offset: mode.identity(),
            pivot,
            mode,
            motion: Motion::Pose(rule),
        });
        Ok(())
    }
    // 会话持有按下时的规则快照：卸载只影响新手势。提交已投影的结果，不重复执行非幂等插件。
    pub fn sample<T>(
        &self,
        w: &mut World,
        owner: Option<&str>,
        d: Option<[f32; 3]>,
        finish: Option<bool>,
        sync: impl FnMut(&World, &[bevy_ecs::entity::Entity]) -> Result<T>,
    ) -> Result<T> {
        let s = w.get_resource::<Gesture>().context("拖动已结束")?;
        ensure!(s.session.as_deref() == owner, "拖动会话不匹配");
        let offset = match (finish, d) {
            (Some(false), _) => s.mode.identity(),
            (_, Some(raw)) => match &s.motion {
                Motion::Pose(rule) => rule(raw)?,
                Motion::Boundary => raw,
            },
            _ => s.offset,
        };
        ensure!(offset.iter().all(|x| x.is_finite()), "拖动量必须有限");
        let out = match s.motion {
            Motion::Pose(_) => {
                let delta = s.mode.delta(s.pivot, offset)?;
                let value = self.api.preview_world(w, delta, sync)?;
                if let Some(commit) = finish {
                    self.api.finish_world(w, commit)?;
                }
                value
            }
            Motion::Boundary => self.api.sample_boundary(w, offset, finish, sync)?,
        };
        if finish.is_some() {
            w.remove_resource::<Gesture>();
        } else {
            w.resource_mut::<Gesture>().offset = offset;
        }
        Ok(out)
    }
}

#[cfg(test)]
#[path = "../tests/unit/gizmos.rs"]
mod tests;
