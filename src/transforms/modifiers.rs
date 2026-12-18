//! 编辑层保存可撤销的创作姿态。插件只贡献局部矩阵求值器，不能直接写文档或 GPU。
//! 求值顺序为导入基 → 手工变换 → 按挂载顺序采样 → 父子传播 → 渲染提取。
use super::{Drag, Entry, History, Node, Step, Transforms, WorldDrag};
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::prelude::{Component, Entity, Resource, World};
use cordis::{Context, Service};
use glam::Mat4;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, RwLock},
    time::Instant,
};

/// 首次手动编辑才分配，保存完整仿射基，包括导入的剪切和镜像。
#[derive(Component, Clone, Copy, Debug)]
pub struct TransformModifier {
    input: Mat4,
    output: Mat4,
}
impl TransformModifier {
    pub fn input(&self) -> Mat4 {
        self.input
    }
    pub fn output(&self) -> Mat4 {
        self.output
    }
}
/// 只有编辑根写入修改器。被父节点带动的子项只更新世界变换。
pub(super) fn author(w: &mut World, id: Entity, output: Mat4) {
    let mut entity = w.entity_mut(id);
    let input = entity.get::<TransformModifier>().map_or_else(
        || entity.get::<Node>().unwrap().local,
        TransformModifier::input,
    );
    let local = if input == output {
        entity.remove::<TransformModifier>();
        input
    } else {
        if let Some(mut m) = entity.get_mut::<TransformModifier>() {
            m.output = output;
        } else {
            entity.insert(TransformModifier { input, output });
        }
        entity.get::<TransformModifier>().unwrap().output()
    };
    entity.get_mut::<Node>().unwrap().local = local;
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Parameter {
    pub label: String,
    pub default: f32,
    pub min: f32,
    pub max: f32,
}
#[derive(Clone, Debug, serde::Serialize)]
pub struct Spec {
    pub key: String,
    pub label: String,
    pub parameters: Vec<Parameter>,
}
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub kind: String,
    pub enabled: bool,
    pub values: Vec<f32>,
}
impl Spec {
    pub fn defaults(&self) -> Layer {
        Layer {
            kind: self.key.clone(),
            enabled: true,
            values: self.parameters.iter().map(|p| p.default).collect(),
        }
    }
    fn check(&self, values: &[f32]) -> Result<()> {
        ensure!(
            self.parameters.len() == values.len(),
            "{}需要 {} 个参数",
            self.label,
            self.parameters.len()
        );
        for (p, v) in self.parameters.iter().zip(values) {
            ensure!(
                (p.min..=p.max).contains(v),
                "{}超出范围 {} 到 {}",
                p.label,
                p.min,
                p.max
            );
        }
        Ok(())
    }
}
/// 参数随实体与历史保存。卸载插件时保留参数，后续重新注册可继续使用。
#[derive(Component, Clone, Default, Debug, PartialEq)]
pub struct Stack(Arc<[Layer]>);
impl Stack {
    pub fn layers(&self) -> &[Layer] {
        &self.0
    }
}
fn put(w: &mut World, id: Entity, stack: Stack) {
    if stack.0.is_empty() {
        w.entity_mut(id).remove::<Stack>();
    } else {
        w.entity_mut(id).insert(stack);
    }
}
#[derive(Clone)]
pub(super) struct StackEdit {
    id: Entity,
    before: Stack,
    after: Stack,
}
impl StackEdit {
    pub(super) fn apply(&self, w: &mut World, forward: bool) -> Result<()> {
        let (from, to) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        ensure!(w.get::<Node>(self.id).is_some(), "修改器所属节点已删除");
        ensure!(
            w.get::<Stack>(self.id).cloned().unwrap_or_default() == *from,
            "修改器已被其他系统修改"
        );
        put(w, self.id, to.clone());
        Ok(())
    }
}

/// 纯函数。时间单位为秒，输入为上一层局部矩阵，同一时刻总是从创作姿态重新求值。
type Evaluate = dyn Fn(Mat4, f64, &[f32]) -> Result<Mat4> + Send + Sync;
#[derive(Clone)]
struct Provider {
    spec: Spec,
    evaluate: Arc<Evaluate>,
}
#[derive(Default)]
struct Registry {
    revision: u64,
    entries: BTreeMap<String, Provider>,
}
#[derive(Default)]
pub struct Modifiers(RwLock<Registry>);
impl Service for Modifiers {
    const NAME: &'static str = "rayweft/scene/modifiers";
}
impl Modifiers {
    pub fn register(
        self: &Arc<Self>,
        ctx: &Context,
        spec: Spec,
        evaluate: impl Fn(Mat4, f64, &[f32]) -> Result<Mat4> + Send + Sync + 'static,
    ) -> Result<()> {
        ensure!(
            !spec.key.trim().is_empty() && !spec.label.trim().is_empty(),
            "修改器需要标识和名称"
        );
        for p in &spec.parameters {
            ensure!(p.min.is_finite() && p.max.is_finite(), "参数范围必须有限");
        }
        spec.check(&spec.defaults().values)?;
        let key = spec.key.clone();
        let weak = Arc::downgrade(self);
        let mut reg = self.0.write().unwrap();
        ensure!(!reg.entries.contains_key(&key), "修改器已注册 {key}");
        ctx.effect_sync(move || {
            if let Some(api) = weak.upgrade() {
                let mut reg = api.0.write().unwrap();
                reg.entries.remove(&key);
                reg.revision = reg.revision.wrapping_add(1);
            }
        })?;
        reg.entries.insert(
            spec.key.clone(),
            Provider {
                spec,
                evaluate: Arc::new(evaluate),
            },
        );
        reg.revision = reg.revision.wrapping_add(1);
        Ok(())
    }
    pub fn specs(&self) -> Vec<Spec> {
        self.0
            .read()
            .unwrap()
            .entries
            .values()
            .map(|p| p.spec.clone())
            .collect()
    }
    pub fn revision(&self) -> u64 {
        self.0.read().unwrap().revision
    }
    /// 同一实体每类一个实例。更新已有项保持次序，新增项接在末尾。
    pub fn configure(&self, w: &mut World, id: Entity, layer: Layer) -> Result<()> {
        {
            let reg = self.0.read().unwrap();
            let spec = &reg
                .entries
                .get(&layer.kind)
                .context("修改器插件未加载")?
                .spec;
            spec.check(&layer.values)?;
        }
        let kind = layer.kind.clone();
        self.change(w, id, &kind, Some(layer))
    }
    pub fn remove(&self, w: &mut World, id: Entity, kind: &str) -> Result<()> {
        self.change(w, id, kind, None)
    }
    fn change(&self, w: &mut World, id: Entity, kind: &str, layer: Option<Layer>) -> Result<()> {
        w.init_resource::<History>();
        ensure!(
            w.resource::<History>().idle() && !Self::active(w),
            "请先结束拖动和动画预览"
        );
        let before = w.get::<Stack>(id).cloned().unwrap_or_default();
        let mut items = before.layers().to_vec();
        match (items.iter().position(|l| l.kind == kind), layer) {
            (Some(i), Some(value)) => items[i] = value,
            (None, Some(value)) => items.push(value),
            (Some(i), None) => {
                items.remove(i);
            }
            (None, None) => anyhow::bail!("节点上没有该修改器"),
        }
        if items == before.layers() {
            return Ok(());
        }
        let edit = Arc::new(StackEdit {
            id,
            before,
            after: Stack(items.into()),
        });
        edit.apply(w, true)?;
        History::push(w, Entry::Modifier(edit));
        Ok(())
    }
    pub fn reset<T>(
        &self,
        w: &mut World,
        id: Entity,
        sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        let input = w
            .get::<TransformModifier>(id)
            .context("该节点尚无手动变换")?
            .input();
        Transforms.edit_local(w, id, input, sync)
    }
}

/// 首帧解析一次层级与插件。只要预览存在，文档就禁止并发改动编辑基或挂载关系。
/// 停止时用同一传播顺序恢复，避免通过逆动画累积数值误差。
#[derive(Resource)]
struct Playback {
    revision: u64,
    order: Vec<Step>,
    tracks: Vec<(Entity, Vec<(Arc<Evaluate>, Vec<f32>)>)>,
    sample: HashMap<Entity, Mat4>,
    seconds: f64,
    clock: Option<(Instant, f64)>,
}
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct State {
    pub active: bool,
    pub playing: bool,
    pub seconds: f64,
}
#[derive(Clone, Copy, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case", tag = "action", deny_unknown_fields)]
pub enum Transport {
    Play,
    Pause,
    Stop,
    Seek { seconds: f64 },
}
impl Modifiers {
    pub fn active(w: &World) -> bool {
        w.contains_resource::<Playback>()
    }
    pub fn state(w: &World) -> State {
        let p = w.get_resource::<Playback>();
        State {
            active: p.is_some(),
            playing: p.is_some_and(|p| p.clock.is_some()),
            seconds: p.map_or(0., |p| p.seconds),
        }
    }
    pub fn due(&self, w: &World) -> Option<Transport> {
        let p = w.get_resource::<Playback>()?;
        if p.revision != self.revision() {
            return Some(Transport::Stop);
        }
        p.clock.map(|_| Transport::Play)
    }
    fn prepare(&self, w: &mut World) -> Result<Playback> {
        let mut tracks = Vec::new();
        let reg = self.0.read().unwrap();
        let revision = reg.revision;
        for (id, stack) in w.query::<(Entity, &Stack)>().iter(w) {
            let mut chain = Vec::new();
            for layer in stack.layers().iter().filter(|l| l.enabled) {
                let Some(p) = reg.entries.get(&layer.kind) else {
                    continue;
                };
                p.spec.check(&layer.values)?;
                chain.push((p.evaluate.clone(), layer.values.clone()));
            }
            if !chain.is_empty() {
                tracks.push((id, chain));
            }
        }
        drop(reg);
        ensure!(!tracks.is_empty(), "请先挂载并启用动画修改器");
        let ids = tracks.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        // 父子同时有动画时，只把最上层节点当传播根。子项仍使用自己的采样局部矩阵。
        let order = WorldDrag::capture(w, &ids)?.order;
        Ok(Playback {
            revision,
            order,
            tracks,
            sample: HashMap::new(),
            seconds: 0.,
            clock: None,
        })
    }
    pub fn transport<T>(
        &self,
        w: &mut World,
        mut op: Transport,
        mut sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        if let Transport::Seek { seconds } = op {
            ensure!(seconds.is_finite() && seconds >= 0., "时间应为非负有限秒数");
        }
        let existed = Self::active(w);
        if !existed && matches!(op, Transport::Stop | Transport::Pause) {
            return sync(w, &[]);
        }
        let mut p = if existed {
            w.remove_resource::<Playback>().unwrap()
        } else {
            self.prepare(w)?
        };
        // 如果插件已卸载，释放先前的函数快照，先让所有受影响的节点回到创作姿态。
        if p.revision != self.revision() {
            op = Transport::Stop;
        }
        let now = Instant::now();
        let clock = match op {
            Transport::Play => Some(p.clock.unwrap_or((now, p.seconds))),
            _ => None,
        };
        let seconds = match op {
            Transport::Seek { seconds } => seconds,
            Transport::Stop => 0.,
            Transport::Pause => p.seconds,
            Transport::Play => {
                let (start, offset) = clock.unwrap();
                offset + now.duration_since(start).as_secs_f64()
            }
        };
        let stop = matches!(op, Transport::Stop);
        let result = (|| {
            let mut sample = HashMap::with_capacity(p.tracks.len());
            if !stop {
                for (id, chain) in &p.tracks {
                    let mut m = w.get::<Node>(*id).context("动画节点已删除")?.local;
                    for (eval, values) in chain {
                        m = eval(m, seconds, values)?;
                        ensure!(
                            m.is_finite() && m.row(3) == glam::Vec4::W && m.inverse().is_finite(),
                            "动画输出需要可逆仿射矩阵"
                        );
                    }
                    sample.insert(*id, m);
                }
            }
            let changed = Drag::evaluate(w, &p.order, &[], true, Some(&sample))?;
            match sync(w, &changed) {
                Ok(status) => {
                    p.seconds = seconds;
                    p.sample = sample;
                    p.clock = clock;
                    Ok(status)
                }
                Err(err) => {
                    Drag::evaluate(w, &p.order, &[], true, Some(&p.sample))?;
                    sync(w, &changed)?;
                    Err(err)
                }
            }
        })();
        let keep = if result.is_err() {
            p.clock = None;
            existed
        } else {
            !stop
        };
        let mut h = w.resource_mut::<History>();
        h.preview = keep;
        h.navigation = None;
        if keep {
            w.insert_resource(p);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{animation::Oscillation, transforms::TransformPlugin};
    use anyhow::Result;
    use glam::Vec3;
    #[test]
    fn hand_edit_cancels_resets_and_rolls_back() -> Result<()> {
        let mut w = World::new();
        let mut basis = Mat4::from_scale(Vec3::new(-2., 1., 3.));
        basis.y_axis.x = 0.25;
        let id = w
            .spawn(Node {
                source_index: 1,
                parent: None,
                local: basis,
                global: basis,
            })
            .id();
        Transforms.begin(&mut w, id)?;
        Transforms.translate_to(&mut w, Vec3::Y)?;
        assert_eq!(w.get::<TransformModifier>(id).unwrap().input(), basis);
        Transforms.cancel(&mut w)?;
        assert!(w.get::<TransformModifier>(id).is_none());
        let delta = Mat4::from_translation(Vec3::X);
        Transforms.world_batch(&mut w, &[id], delta, |_, _| Ok(()))?;
        let edited = delta * basis;
        assert_eq!(w.get::<TransformModifier>(id).unwrap().output(), edited);
        let api = Modifiers::default();
        assert!(
            api.reset(&mut w, id, |world, _| {
                ensure!(
                    world.get::<Node>(id).unwrap().local == edited,
                    "模拟渲染拒绝"
                );
                Ok(())
            })
            .is_err()
        );
        assert_eq!(w.get::<TransformModifier>(id).unwrap().input(), basis);
        api.reset(&mut w, id, |_, _| Ok(()))?;
        assert_eq!(w.get::<Node>(id).unwrap().local, basis);
        assert!(w.get::<TransformModifier>(id).is_none());
        Transforms.undo(&mut w)?;
        assert_eq!(w.get::<TransformModifier>(id).unwrap().output(), edited);
        Transforms.undo(&mut w)?;
        assert!(w.get::<TransformModifier>(id).is_none());
        Ok(())
    }
    #[test]
    fn plugin_sampling_history_and_reload() -> Result<()> {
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
        let _service = mount!(TransformPlugin);
        let api = ctx.try_service::<Modifiers>()?;
        assert!(api.specs().is_empty());
        let plugin = mount!(Oscillation);
        let spec = api.specs().pop().unwrap();
        let mut w = World::new();
        let root = Transforms.group(&mut w, None, "楼层")?;
        let child = Transforms.group(&mut w, Some(root), "灯具")?;
        let pos = |w: &World, id: Entity| w.get::<Node>(id).unwrap().global.w_axis.truncate();
        Transforms.world_batch(&mut w, &[child], Mat4::from_translation(Vec3::Z), |_, _| {
            Ok(())
        })?;
        let mut layer = spec.defaults();
        api.configure(&mut w, root, layer.clone())?;
        layer.values = vec![0., 2., 0., 4.];
        api.configure(&mut w, child, layer.clone())?;
        let mut invalid = layer.clone();
        invalid.values[3] = 0.;
        assert!(api.configure(&mut w, root, invalid).is_err());
        let sample = |w: &mut World, seconds| {
            api.transport(w, Transport::Seek { seconds }, |_, ids| Ok(ids.len()))
        };
        assert_eq!(sample(&mut w, 1.)?, 2);
        assert_eq!(pos(&w, child), Vec3::new(1., 2., 1.));
        assert_eq!(sample(&mut w, 1.)?, 0);
        assert_eq!(sample(&mut w, 3.)?, 2);
        assert_eq!(pos(&w, child), Vec3::new(-1., -2., 1.));
        assert!(Transforms.undo(&mut w).is_err());
        assert_eq!(
            w.get::<Node>(child).unwrap().local.w_axis.truncate(),
            Vec3::Z
        );
        let mut reject = true;
        assert!(
            api.transport(&mut w, Transport::Seek { seconds: 1. }, |_, _| {
                ensure!(!std::mem::take(&mut reject), "模拟同步失败");
                Ok(())
            })
            .is_err()
        );
        assert_eq!(pos(&w, child), Vec3::new(-1., -2., 1.));
        assert_eq!(Modifiers::state(&w).seconds, 3.);
        rt.block_on(plugin.dispose())?;
        assert!(api.specs().is_empty());
        let stop = api.due(&w).unwrap();
        api.transport(&mut w, stop, |_, _| Ok(()))?;
        assert_eq!(pos(&w, child), Vec3::Z);
        assert!(!Modifiers::active(&w));
        let _again = mount!(Oscillation);
        Transforms.undo(&mut w)?;
        assert!(w.get::<Stack>(child).is_none());
        Transforms.redo(&mut w)?;
        assert_eq!(sample(&mut w, 1.)?, 2);
        assert_eq!(pos(&w, child), Vec3::new(1., 2., 1.));
        api.transport(&mut w, Transport::Stop, |_, _| Ok(()))?;
        layer.enabled = false;
        api.configure(&mut w, child, layer)?;
        sample(&mut w, 1.)?;
        assert_eq!(pos(&w, child), Vec3::X + Vec3::Z);
        api.transport(&mut w, Transport::Stop, |_, _| Ok(()))?;
        api.remove(&mut w, child, &spec.key)?;
        assert!(w.get::<Stack>(child).is_none());
        Transforms.undo(&mut w)?;
        assert!(!w.get::<Stack>(child).unwrap().layers()[0].enabled);
        Ok(())
    }
}
