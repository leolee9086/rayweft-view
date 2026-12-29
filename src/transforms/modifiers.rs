//! 编辑层保存可撤销的创作姿态。插件只贡献局部矩阵求值器，不能直接写文档或 GPU。
//! 求值顺序为导入基 → 手工变换 → 按挂载顺序采样 → 父子传播 → 渲染提取。
use super::{Drag, Entry, History, LiveGesture, Node, PoseSource, Step, Transforms, WorldDrag};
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
#[derive(Component, Clone, Copy, Debug, PartialEq)]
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
/// 重挂是更换局部坐标系，不是一次手动变换。没有编辑记录的节点不能凭空多出
/// “重置变换”；有编辑记录的节点则连同重置基一起换算，并保存原矩阵供无损撤销。
#[derive(Clone, Debug, Default)]
pub(super) struct Rebase(Option<Box<[TransformModifier; 2]>>);

impl Rebase {
    pub(super) fn prepare(
        w: &World,
        id: Entity,
        parent: Option<Entity>,
        basis: Mat4,
        local: Mat4,
    ) -> Result<Self> {
        let node = w.get::<Node>(id).context("移动节点已删除")?;
        let tracked = |e| w.get::<Stack>(e).is_some_and(|s| !s.layers().is_empty());
        // 最近有动画的祖先相同，则它以上的整段动态父链也相同。新组只贡献静态平移，
        // 传入新组的公共父级即可；不必遍历所有后代，后代仍沿用原局部矩阵。
        // 成环兜底只取实体槽位总数的上界：`World::entity_count` 每次都要遍历全部实体元数据，
        // 每个根调用两次会把一次局部拖放变成十万节点全表扫描。
        let slots = w.entities().len();
        let nearest = |mut cursor: Option<Entity>| -> Result<Option<Entity>> {
            for _ in 0..=slots {
                let Some(p) = cursor else {
                    return Ok(None);
                };
                if tracked(p) {
                    return Ok(Some(p));
                }
                cursor = w.get::<Node>(p).context("父级已删除")?.parent;
            }
            anyhow::bail!("层级存在循环")
        };
        let old = nearest(node.parent)?;
        let next = nearest(parent)?;
        if old != next || (tracked(id) && local != node.local) {
            let animated = if old == next {
                id
            } else {
                old.or(next).unwrap()
            };
            let name = w.get::<crate::native::Label>(animated).map_or_else(
                || animated.to_bits().to_string(),
                |label| label.0.to_string(),
            );
            anyhow::bail!("「{name}」的动画依赖原父级或局部坐标，不能保持整段动画，未移动任何节点");
        }
        let Some(&before) = w.get::<TransformModifier>(id) else {
            return Ok(Self::default());
        };
        ensure!(before.output == node.local, "修改器与节点位姿不一致");
        let prior = match node.parent {
            Some(p) => w.get::<Node>(p).context("父级已删除")?.global,
            None => Mat4::IDENTITY,
        };
        let world_input = prior * before.input;
        let input = if prior == basis {
            before.input
        } else {
            basis.inverse() * world_input
        };
        ensure!(
            input.is_finite()
                && input.inverse().is_finite()
                && (basis * input)
                    .to_cols_array()
                    .into_iter()
                    .zip(world_input.to_cols_array())
                    .all(|(a, b)| (a - b).abs() <= 1e-5 * b.abs().max(1.)),
            "无法保留手动变换的重置位置"
        );
        Ok(Self(Some(Box::new([
            before,
            TransformModifier {
                input,
                output: local,
            },
        ]))))
    }

    pub(super) fn verify(&self, w: &World, id: Entity, forward: bool) -> Result<()> {
        let expected = self.0.as_ref().map(|pair| &pair[usize::from(!forward)]);
        ensure!(
            w.get::<TransformModifier>(id) == expected,
            "节点的手动变换已变化"
        );
        Ok(())
    }

    pub(super) fn install(&self, w: &mut World, id: Entity, forward: bool) {
        if let Some(pair) = &self.0 {
            *w.get_mut::<TransformModifier>(id)
                .expect("已预检的手动变换") = pair[usize::from(forward)];
        }
    }
}

/// 只有编辑根写入修改器。被父节点带动的子项只更新世界变换。
pub(super) fn author(w: &mut World, id: Entity, output: Mat4, global: Mat4) {
    let mut entity = w.entity_mut(id);
    if let Some(mut modifier) = entity.get_mut::<TransformModifier>() {
        if modifier.input == output {
            entity.remove::<TransformModifier>();
        } else {
            modifier.output = output;
        }
    } else {
        let input = entity.get::<Node>().unwrap().local;
        if input != output {
            entity.insert(TransformModifier { input, output });
        }
    }
    // 插入或移除组件可能改变实体所在表，最后一次借用同时写回局部和世界位姿。
    let mut node = entity.get_mut::<Node>().unwrap();
    node.local = output;
    node.global = global;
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
    pub fn check(&self, values: &[f32]) -> Result<()> {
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
    pub(crate) fn from_layers(layers: Vec<Layer>) -> Self {
        Self(layers.into())
    }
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
    pub(super) id: Entity,
    pub(super) before: Stack,
    pub(super) after: Stack,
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
        self.validate(&layer)?;
        let kind = layer.kind.clone();
        self.change(w, id, &kind, Some(layer), None)
    }
    /// 面板实时调节：与 configure 同样的插件规格校验，同一手势内的连续采样合并为一步撤销。
    /// 宿主同步失败时恢复原挂载栈且不写历史。
    pub fn configure_live<T>(
        &self,
        w: &mut World,
        id: Entity,
        layer: Layer,
        gesture: &LiveGesture,
        mut sync: impl FnMut(&mut World) -> Result<T>,
    ) -> Result<T> {
        self.validate(&layer)?;
        let kind = layer.kind.clone();
        let Some(edit) = self.prepare_edit(w, id, &kind, Some(layer))? else {
            return sync(w);
        };
        edit.apply(w, true)?;
        match sync(w) {
            Ok(status) => {
                History::push(w, Entry::Modifier(edit, Some(gesture.clone())));
                Ok(status)
            }
            Err(err) => {
                edit.apply(w, false)?;
                Err(err)
            }
        }
    }
    fn validate(&self, layer: &Layer) -> Result<()> {
        let reg = self.0.read().unwrap();
        let spec = &reg
            .entries
            .get(&layer.kind)
            .context("修改器插件未加载")?
            .spec;
        spec.check(&layer.values)
    }
    pub fn remove(&self, w: &mut World, id: Entity, kind: &str) -> Result<()> {
        self.change(w, id, kind, None, None)
    }
    /// 按当前挂载栈构造变更；相同内容返回 None，不占历史。
    fn prepare_edit(
        &self,
        w: &mut World,
        id: Entity,
        kind: &str,
        layer: Option<Layer>,
    ) -> Result<Option<Arc<StackEdit>>> {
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
            return Ok(None);
        }
        Ok(Some(Arc::new(StackEdit {
            id,
            before,
            after: Stack(items.into()),
        })))
    }
    fn change(
        &self,
        w: &mut World,
        id: Entity,
        kind: &str,
        layer: Option<Layer>,
        gesture: Option<LiveGesture>,
    ) -> Result<()> {
        if let Some(edit) = self.prepare_edit(w, id, kind, layer)? {
            edit.apply(w, true)?;
            History::push(w, Entry::Modifier(edit, gesture));
        }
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

// 同一实体的求值器与参数按挂载顺序绑定，播放时直接遍历。
type PlaybackTrack = (Entity, Vec<(Arc<Evaluate>, Vec<f32>)>);

/// 首帧解析一次层级与插件。只要预览存在，文档就禁止并发改动编辑基或挂载关系。
/// 停止时用同一传播顺序恢复，避免通过逆动画累积数值误差。
#[derive(Resource)]
struct Playback {
    revision: u64,
    order: Vec<Step>,
    tracks: Vec<PlaybackTrack>,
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
            let changed = Drag::evaluate(w, &p.order, PoseSource::Animation(&sample), true)?;
            match sync(w, &changed) {
                Ok(status) => {
                    p.seconds = seconds;
                    p.sample = sample;
                    p.clock = clock;
                    Ok(status)
                }
                Err(err) => {
                    Drag::evaluate(w, &p.order, PoseSource::Animation(&p.sample), true)?;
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
#[path = "../../tests/unit/transforms/modifiers.rs"]
mod tests;
