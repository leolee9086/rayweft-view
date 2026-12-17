//! 可插拔的世界平移约束。插件贡献算法，文档保存当前会话，输入源仅提交总位移。
use crate::{trace::Trace, transforms::Transforms};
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
    rules: RwLock<BTreeMap<String, Rule>>,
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
        for (name, mask) in [
            ("x", 1),
            ("y", 2),
            ("z", 4),
            ("xy", 3),
            ("xz", 5),
            ("yz", 6),
            ("free", 7),
        ] {
            api.register(&ctx, name, move |d| {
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
impl Gizmos {
    pub fn register(
        self: &Arc<Self>,
        ctx: &Context,
        name: &str,
        rule: impl Fn([f32; 3]) -> Result<[f32; 3]> + Send + Sync + 'static,
    ) -> Result<()> {
        ensure!(!name.trim().is_empty(), "约束名为空");
        let name = name.to_owned();
        let weak = Arc::downgrade(self);
        let mut rules = self.rules.write().unwrap();
        ensure!(!rules.contains_key(&name), "约束已注册：{name}");
        let key = name.clone();
        ctx.effect_sync(move || {
            if let Some(api) = weak.upgrade() {
                api.rules.write().unwrap().remove(&key);
            }
        })?;
        rules.insert(name, Arc::new(rule));
        Ok(())
    }
    pub fn names(&self) -> Vec<String> {
        self.rules.read().unwrap().keys().cloned().collect()
    }
    fn resolve(&self, name: &str) -> Result<Rule> {
        self.rules
            .read()
            .unwrap()
            .get(name)
            .cloned()
            .context("约束未注册或已卸载")
    }
    pub fn begin(
        &self,
        t: &mut Trace,
        w: &mut World,
        entities: Vec<String>,
        constraint: String,
        remote: bool,
    ) -> Result<()> {
        ensure!(!entities.is_empty(), "请至少选择一个实体");
        ensure!(!w.contains_resource::<Gesture>(), "已有拖动会话");
        let rule = self.resolve(&constraint)?;
        t.start_world_drag(&self.api, w, &entities)?;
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
    pub fn sample(
        &self,
        t: &mut Trace,
        w: &mut World,
        owner: Option<&str>,
        d: Option<[f32; 3]>,
        finish: Option<bool>,
    ) -> Result<(usize, bool)> {
        let s = w.get_resource::<Gesture>().context("拖动已结束")?;
        ensure!(s.session.as_deref() == owner, "拖动会话不匹配");
        let offset = match (finish, d) {
            (Some(false), _) => [0.; 3],
            (_, Some(raw)) => (s.rule)(raw)?,
            _ => s.offset,
        };
        ensure!(offset.iter().all(|x| x.is_finite()), "位移必须有限");
        let out = t.drag_world(&self.api, w, offset, finish)?;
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
                .register(&c, "grid", |d| Ok(d.map(f32::round)))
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
        let grid = mount!(Grid);
        let pinned = api.resolve("grid")?;
        assert_eq!(pinned([1.2, 2.7, 0.])?, [1., 3., 0.]);
        rt.block_on(grid.dispose())?;
        assert!(api.resolve("grid").is_err());
        assert_eq!(api.resolve("xz")?([1., 2., 3.])?, [1., 0., 3.]);
        rt.block_on(standard.dispose())?;
        assert!(api.names().is_empty());
        Ok(())
    }
}
