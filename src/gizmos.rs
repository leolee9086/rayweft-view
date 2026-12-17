//! 可插拔的世界平移约束。插件贡献算法，文档保存当前会话，输入源仅提交总位移。
use crate::transforms::Transforms;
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
#[derive(Resource, serde::Serialize)]
pub struct Gesture {
    pub session: Option<String>,
    pub entities: Vec<String>,
    pub constraint: String,
    pub offset: [f32; 3],
    #[serde(skip)]
    rule: Rule,
}
/// 插件以世界向量声明约束几何；视口投影、拾取和拖动共用同一份描述。
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape3 {
    Arrow([f32; 3]),
    Plane { u: [f32; 3], v: [f32; 3] },
    Center,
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
                Shape3::Arrow(a) => unit(a),
                Shape3::Plane { u, v } =>
                    unit(u) && unit(v) && glam::Vec3::from(u).dot(v.into()).abs() < 1e-5,
                Shape3::Center => true,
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
    fn resolve(&self, name: &str) -> Result<Rule> {
        self.rules
            .read()
            .unwrap()
            .entries
            .get(name)
            .map(|(rule, _)| rule.clone())
            .context("约束未注册或已卸载")
    }
    pub fn begin(
        &self,
        w: &mut World,
        entities: Vec<String>,
        constraint: String,
        remote: bool,
    ) -> Result<()> {
        ensure!(!entities.is_empty(), "请至少选择一个实体");
        ensure!(!w.contains_resource::<Gesture>(), "已有拖动会话");
        let rule = self.resolve(&constraint)?;
        let ids=entities.iter().map(|s|bevy_ecs::entity::Entity::try_from_bits(s.parse()?).context("无效实体句柄")).collect::<Result<Vec<_>>>()?;self.api.begin_world(w,&ids)?;
        let session = remote.then(|| self.next.fetch_add(1, Ordering::Relaxed).to_string());
        w.insert_resource(Gesture {
            session,
            entities,
            constraint,
            offset: [0.; 3],
            rule,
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
        sync:impl FnMut(&World,&[bevy_ecs::entity::Entity])->Result<T>,)->Result<T>{
        let s = w.get_resource::<Gesture>().context("拖动已结束")?;
        ensure!(s.session.as_deref() == owner, "拖动会话不匹配");
        let offset = match (finish, d) {
            (Some(false), _) => [0.; 3],
            (_, Some(raw)) => (s.rule)(raw)?,
            _ => s.offset,
        };
        ensure!(offset.iter().all(|x| x.is_finite()), "位移必须有限");
        let out=self.api.preview_world(w,glam::Mat4::from_translation(offset.into()),sync)?;if let Some(commit)=finish{self.api.finish_world(w,commit)?;}
        if finish.is_some() {
            w.remove_resource::<Gesture>();
        } else {
            w.resource_mut::<Gesture>().offset = offset;
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Grid;
    impl Plugin for Grid {
        type Config = ();
        type Input = ();
        type PrepareError = std::convert::Infallible;
        type ApplyError = std::io::Error;
        fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
            Ok(())
        }
        async fn apply(&self, c: Context, _: &()) -> Result<(), Self::ApplyError> {
            c.try_service::<Gizmos>()
                .map_err(std::io::Error::other)?
                .register_handle(
                    &c,
                    HandleSpec::new("grid", Shape3::Arrow([-1., 0., 0.]), [255, 123, 3], 105.),
                    |d| Ok(d.map(f32::round)),
                )
                .map_err(std::io::Error::other)
        }
    }
    #[test]
    fn gizmo_extension_lifecycle() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let ctx = Context::new();
        macro_rules! mount {
            ($p:expr) => {
                rt.block_on(ctx.spawn(cordis::PreparedPlugin::from_input($p, ())))
                    .map_err(|e| anyhow::anyhow!("{e}"))?
            };
        }
        let _t = mount!(crate::transforms::TransformPlugin);
        let _g = mount!(GizmoPlugin);
        let standard = mount!(TranslationHandles);
        let api = ctx.try_service::<Gizmos>()?;
        // 仅挂载编辑服务；没有窗口、GPU、Trace 或材质插件。
        let mut w=World::new();let id=w.spawn(crate::scene::Node{source_index:0,parent:None,local:glam::Mat4::IDENTITY,global:glam::Mat4::IDENTITY}).id();
        let ids=vec![id.to_bits().to_string()];let read=|w:&World|w.get::<crate::scene::Node>(id).unwrap().global.w_axis.truncate();
        for commit in [false,true]{
            api.begin(&mut w,ids.clone(),"xz".into(),false)?;
            let changes=api.sample(&mut w,None,Some([1.,4.,-2.]),None,|_,changes|Ok(changes.to_vec()))?;
            assert_eq!(changes,[id]);assert_eq!(read(&w),glam::Vec3::new(1.,0.,-2.));
            api.sample(&mut w,None,None,Some(commit),|_,_|Ok(()))?;assert!(!w.contains_resource::<Gesture>());
            if commit{api.api.undo(&mut w)?;}assert_eq!(read(&w),glam::Vec3::ZERO);
        }
        let grid = mount!(Grid);
        let before = api.handles();
        assert!(before.iter().any(|h| h.name == "grid"));
        let pinned = api.resolve("grid")?;
        assert_eq!(pinned([1.2, 2.7, 0.])?, [1., 3., 0.]);
        rt.block_on(grid.dispose())?;
        assert!(!api.handles().iter().any(|h| h.name == "grid"));
        assert_eq!(before.len(), 8);
        assert!(api.resolve("grid").is_err());
        assert_eq!(api.resolve("xz")?([1., 2., 3.])?, [1., 0., 3.]);
        rt.block_on(standard.dispose())?;
        assert!(api.handles().is_empty());
        assert!(api.names().is_empty());
        Ok(())
    }
}
