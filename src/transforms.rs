//! Cordis 暴露操作，状态随 Bevy World 销毁。外部系统只需提交局部矩阵，
//! 渲染提取通过返回的实体列表或 Changed<Node> 消费世界变换。
use crate::scene::Node;
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::prelude::{Entity, Resource, World};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use glam::{Mat4, Vec3};
use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    sync::Arc,
};
pub mod lights;
pub mod modifiers;
mod tree;
pub(crate) use history::Parked;
mod history;
use history::Entry;
pub use history::SceneChange;

/// 保留原始仿射基（包括剪切、镜像），不经过有损 TRS 分解。
/// 父空间绕自身原点按 X、Y、Z 依次旋转；缩放沿节点本地各轴。
#[derive(Clone, Copy, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PoseEdit {
    pub position: Option<[f32; 3]>,
    pub rotate_deg: Option<[f32; 3]>,
    pub scale_by: Option<[f32; 3]>,
}
impl PoseEdit {
    pub fn matrix(self, mut m: Mat4) -> Result<Mat4> {
        let position = self.position.map(Vec3::from).unwrap_or(m.w_axis.truncate());
        if let Some(angles) = self.rotate_deg {
            let [x, y, z] = angles.map(f32::to_radians);
            ensure!(
                x.is_finite() && y.is_finite() && z.is_finite(),
                "旋转角必须有限"
            );
            let r = glam::Quat::from_euler(glam::EulerRot::ZYX, z, y, x);
            m = Mat4::from_quat(r) * m;
        }
        if let Some([x, y, z]) = self.scale_by {
            ensure!(x > 0. && y > 0. && z > 0., "缩放倍率须为正");
            m.x_axis *= x;
            m.y_axis *= y;
            m.z_axis *= z;
        }
        m.w_axis = position.extend(1.);
        ensure!(
            m.is_finite() && m.inverse().is_finite(),
            "位姿必须有限且可逆"
        );
        Ok(m)
    }
}
/// 世界轴共用增量，先按轴缩放再绕共同枢轴旋转，最后位移。
#[derive(Clone, Copy, Debug, Default, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorldEdit {
    pub translation: Option<[f32; 3]>,
    pub pivot: Option<[f32; 3]>,
    pub rotate_deg: Option<[f32; 3]>,
    pub scale_by: Option<[f32; 3]>,
}
impl WorldEdit {
    pub fn matrix(self) -> Result<Mat4> {
        let p = Vec3::from(self.pivot.unwrap_or_default());
        let d = Vec3::from(self.translation.unwrap_or_default());
        let mut m = PoseEdit {
            position: None,
            rotate_deg: self.rotate_deg,
            scale_by: self.scale_by,
        }
        .matrix(Mat4::IDENTITY)?;
        m.w_axis = (d + (p - m.transform_vector3(p))).extend(1.);
        ensure!(m.is_finite(), "世界枢轴或位移无效");
        Ok(m)
    }
}
pub struct TransformPlugin;
pub struct Transforms;
impl Service for Transforms {
    const NAME: &'static str = "rayweft/scene/transforms";
}
impl Plugin for TransformPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _publication = ctx.provide(Arc::new(Transforms))?;
        let _modifiers = ctx.provide(Arc::new(modifiers::Modifiers::default()))?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Edit {
    id: Entity,
    parent: Option<Entity>,
    next_parent: Option<Entity>,
    before: Mat4,
    after: Mat4,
}
#[derive(Default, Resource)]
pub(crate) struct HierarchyRevision(pub u64);
// 每份文档按需构建一次邻接表；普通位姿写入不会触发组件插入或移除钩子。
#[derive(Resource)]
struct ChildrenIndex {
    revision: u64,
    children: HashMap<Entity, Vec<Entity>>,
}
pub(crate) fn topology_changed(
    mut w: bevy_ecs::world::DeferredWorld,
    _: bevy_ecs::lifecycle::HookContext,
) {
    // 首次查询前无需记录创建场景时的每次插入。
    if let Some(mut revision) = w.get_resource_mut::<HierarchyRevision>() {
        revision.0 = revision.0.wrapping_add(1);
    }
}
impl ChildrenIndex {
    fn get(w: &mut World) -> &Self {
        w.init_resource::<HierarchyRevision>();
        let revision = w.resource::<HierarchyRevision>().0;
        if w.get_resource::<Self>()
            .is_none_or(|cached| cached.revision != revision)
        {
            let mut children = HashMap::<Entity, Vec<Entity>>::new();
            for (id, node) in w.query::<(Entity, &Node)>().iter(w) {
                if let Some(p) = node.parent {
                    children.entry(p).or_default().push(id);
                }
            }
            w.insert_resource(Self { revision, children });
        }
        w.resource::<Self>()
    }
}
#[derive(Default, Resource)]
struct History {
    preview: bool,
    navigation: Option<Entity>,
    world_drag: Option<WorldDrag>,
    drag: Option<Drag>,
    undo: Vec<Entry>,
    redo: Vec<Entry>,
}
// 父先子后：只有各棵子树的根需要向外查询父节点，其余直接按下标读暂存矩阵。
struct Step {
    id: Entity,
    parent: Option<Entity>,
    parent_slot: Option<usize>,
}
struct Drag {
    edit: Edit,
    order: Vec<Step>,
}

impl Drag {
    // 拖动开始时建立父先子后顺序，预览只走受影响的子树。层级编辑须先结束拖动。
    fn new(w: &mut World, edit: Edit) -> Result<Self> {
        Ok(Self {
            edit,
            order: Self::forest(w, &[edit])?,
        })
    }
    fn forest(w: &mut World, roots: &[Edit]) -> Result<Vec<Step>> {
        let children = &ChildrenIndex::get(w).children;
        let mut order: Vec<_> = roots
            .iter()
            .map(|e| Step {
                id: e.id,
                parent: e.parent,
                parent_slot: None,
            })
            .collect();
        let mut seen: HashSet<_> = roots.iter().map(|e| e.id).collect();
        let mut i = 0;
        while i < order.len() {
            let parent = order[i].id;
            for &child in children.get(&parent).into_iter().flatten() {
                ensure!(seen.insert(child), "变换层级存在循环");
                order.push(Step {
                    id: child,
                    parent: Some(parent),
                    parent_slot: Some(i),
                });
            }
            i += 1;
        }
        Ok(order)
    }
    fn apply(&mut self, w: &mut World, local: Mat4) -> Result<Vec<Entity>> {
        let edit = Edit {
            before: self.edit.after,
            after: local,
            ..self.edit
        };
        let changed = Self::propagate(w, &self.order, &[edit], true)?;
        self.edit.after = local;
        Ok(changed)
    }
    // 所有根节点在队列头部，子树共享一次世界变换计算和原子写入。
    fn propagate(
        w: &mut World,
        order: &[Step],
        roots: &[Edit],
        forward: bool,
    ) -> Result<Vec<Entity>> {
        Self::evaluate(w, order, roots, forward, None)
    }
    // 编辑直接发布局部基，动画只在传播时覆盖采样节点，保留 Node.local 供下次编辑。
    fn evaluate(
        w: &mut World,
        order: &[Step],
        roots: &[Edit],
        forward: bool,
        sample: Option<&HashMap<Entity, Mat4>>,
    ) -> Result<Vec<Entity>> {
        let mut globals = Vec::<Mat4>::with_capacity(order.len());
        let mut writes = Vec::with_capacity(order.len());
        for (index, step) in order.iter().enumerate() {
            let (id, parent) = (step.id, step.parent);
            let node = w.get::<Node>(id).context("节点已删除")?;
            ensure!(node.parent == parent, "层级已变化");
            let m = if let Some(e) = roots.get(index) {
                let (from, local) = if forward {
                    (e.before, e.after)
                } else {
                    (e.after, e.before)
                };
                ensure!(node.local == from, "变换被其他系统修改");
                ensure!(
                    local.is_finite() && local.row(3) == glam::Vec4::W,
                    "需要有限的仿射变换"
                );
                local
            } else {
                sample
                    .and_then(|s| s.get(&id))
                    .copied()
                    .unwrap_or(node.local)
            };
            let global = match (step.parent_slot, parent) {
                (Some(slot), _) => globals[slot] * m,
                (None, Some(p)) => w.get::<Node>(p).context("父节点已删除")?.global * m,
                (None, None) => m,
            };
            ensure!(global.is_finite(), "世界变换溢出");
            globals.push(global);
            if (index < roots.len() && node.local != m) || node.global != global {
                writes.push(index);
            }
        }
        // 数值与层级全部通过后才写回。后代只需要更新世界矩阵。
        let mut changed = Vec::with_capacity(writes.len());
        for i in writes {
            let id = order[i].id;
            if let Some(e) = roots.get(i) {
                modifiers::author(w, id, if forward { e.after } else { e.before });
            }
            w.get_mut::<Node>(id).unwrap().global = globals[i];
            changed.push(id);
        }
        Ok(changed)
    }
}

struct WorldDrag {
    roots: Vec<Edit>,
    bases: Vec<(Mat4, Mat4)>,
    order: Vec<Step>,
}
impl History {
    fn idle(&self) -> bool {
        !self.preview && self.drag.is_none() && self.world_drag.is_none()
    }
}
impl WorldDrag {
    fn capture(w: &mut World, ids: &[Entity]) -> Result<Self> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        ensure!(!ids.is_empty(), "需要选择实体");
        let mut bases = Vec::new();
        let selected: HashSet<_> = ids.iter().copied().collect();
        let mut seen = HashSet::new();
        let mut edits = Vec::new();
        for &id in &selected {
            let n = w.get::<Node>(id).context("节点已删除")?;
            let mut cursor = n.parent;
            seen.clear();
            seen.insert(id);
            let mut covered = false;
            while let Some(p) = cursor {
                ensure!(seen.insert(p), "层级循环");
                covered |= selected.contains(&p);
                cursor = w.get::<Node>(p).context("父节点已删除")?.parent;
            }
            if covered {
                continue;
            }
            let basis = n
                .parent
                .map(|p| w.get::<Node>(p).unwrap().global)
                .unwrap_or(Mat4::IDENTITY);
            ensure!(basis.inverse().is_finite(), "父级不可逆");
            bases.push((basis, n.global));
            edits.push(Edit {
                id,
                parent: n.parent,
                next_parent: n.parent,
                before: n.local,
                after: n.local,
            });
        }
        let order = Drag::forest(w, &edits)?;
        Ok(Self {
            roots: edits,
            bases,
            order,
        })
    }
    // 每一帧从按下时的基准求目标；与上一帧的差异只用于提交和失败恢复。
    fn sample<T>(
        &mut self,
        w: &mut World,
        delta: Mat4,
        mut sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            delta.is_finite() && delta.row(3) == glam::Vec4::W && delta.inverse().is_finite(),
            "需要可逆仿射增量"
        );
        let mut edits = Vec::with_capacity(self.roots.len());
        for (root, &(basis, global)) in self.roots.iter().zip(&self.bases) {
            if let Some(p) = root.parent {
                ensure!(
                    w.get::<Node>(p).map(|n| n.global) == Some(basis),
                    "拖动期间父级已变化"
                );
            }
            let after = if delta == Mat4::IDENTITY {
                root.before
            } else if root.parent.is_none() {
                delta * global
            } else {
                Mat4::from(
                    glam::Affine3A::from_mat4(basis).inverse()
                        * glam::Affine3A::from_mat4(delta * global),
                )
            };
            ensure!(
                after.is_finite() && after.inverse().is_finite(),
                "世界变换不可逆"
            );
            edits.push(Edit {
                before: root.after,
                after,
                ..*root
            });
        }
        let order = &self.order;
        let changed = Drag::propagate(w, order, &edits, true)?;
        let status = match sync(w, &changed) {
            Ok(v) => v,
            Err(err) => {
                Drag::propagate(w, order, &edits, false)?;
                sync(w, &changed)?;
                return Err(err);
            }
        };
        for (root, edit) in self.roots.iter_mut().zip(edits) {
            root.after = edit.after;
        }
        Ok(status)
    }
    fn commit(mut self, w: &mut World) {
        self.roots.retain(|e| e.before != e.after);
        if !self.roots.is_empty() {
            History::push(w, Entry::Pose(self.roots.into()));
        }
    }
}
impl Transforms {
    /// 连续的外部导航合并为一条叶节点位姿记录，避免每个鼠标事件重建层级。
    pub(crate) fn navigate_leaf(&self, w: &mut World, id: Entity, global: Mat4) -> Result<()> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let node = w.get::<Node>(id).context("导航节点已删除")?;
        let parent = node.parent;
        let before = node.local;
        let after = if let Some(p) = parent {
            let basis = w.get::<Node>(p).context("父节点已删除")?.global;
            ensure!(basis.inverse().is_finite(), "父级不可逆");
            Mat4::from(
                glam::Affine3A::from_mat4(basis).inverse() * glam::Affine3A::from_mat4(global),
            )
        } else {
            global
        };
        ensure!(
            after.is_finite() && after.inverse().is_finite(),
            "导航位姿不可逆"
        );
        modifiers::author(w, id, after);
        w.get_mut::<Node>(id).unwrap().global = global;
        let mut h = w.resource_mut::<History>();
        if h.navigation == Some(id)
            && let Some(Entry::Pose(last)) = h.undo.last_mut()
            && last[0].after == before
            && last[0].parent == parent
        {
            Arc::make_mut(last)[0].after = after;
            return Ok(());
        }
        History::push(
            w,
            Entry::Pose(Arc::from([Edit {
                id,
                parent,
                next_parent: parent,
                before,
                after,
            }])),
        );
        w.resource_mut::<History>().navigation = Some(id);
        Ok(())
    }
    /// 世界增量统一左乘，选中的后代只经父节点传播。提交回调失败时保留原有重做栈。
    pub fn world_batch<T>(
        &self,
        w: &mut World,
        ids: &[Entity],
        delta: Mat4,
        sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        let mut drag = WorldDrag::capture(w, ids)?;
        let status = drag.sample(w, delta, sync)?;
        drag.commit(w);
        Ok(status)
    }
    pub fn begin_world(&self, w: &mut World, ids: &[Entity]) -> Result<()> {
        let drag = WorldDrag::capture(w, ids)?;
        w.resource_mut::<History>().world_drag = Some(drag);
        Ok(())
    }
    pub fn preview_world<T>(
        &self,
        w: &mut World,
        delta: Mat4,
        sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        ensure!(w.contains_resource::<History>(), "尚未开始拖动");
        w.resource_scope(|w, mut h: bevy_ecs::prelude::Mut<History>| {
            h.world_drag
                .as_mut()
                .context("尚未开始拖动")?
                .sample(w, delta, sync)
        })
    }
    pub fn finish_world(&self, w: &mut World, commit: bool) -> Result<()> {
        let session = w
            .get_resource::<History>()
            .and_then(|h| h.world_drag.as_ref())
            .context("尚未开始拖动")?;
        for e in &session.roots {
            let n = w.get::<Node>(e.id).context("节点已删除")?;
            ensure!(n.parent == e.parent && n.local == e.after, "拖动冲突");
            ensure!(commit || e.before == e.after, "取消前请恢复起始位姿");
        }
        let drag = w.resource_mut::<History>().world_drag.take().unwrap();
        if commit {
            drag.commit(w);
        }
        Ok(())
    }
    /// 改挂只改变局部基与父边，世界矩阵以及子树保持原值，避免无意义的 GPU 更新。
    pub fn reparent(&self, w: &mut World, id: Entity, parent: Option<Entity>) -> Result<()> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let n = w.get::<Node>(id).context("节点已删除")?;
        if n.parent == parent {
            return Ok(());
        }
        let basis = parent
            .map(|p| w.get::<Node>(p).map(|n| n.global).context("父节点已删除"))
            .transpose()?
            .unwrap_or(Mat4::IDENTITY);
        let local = Mat4::from(
            glam::Affine3A::from_mat4(basis).inverse() * glam::Affine3A::from_mat4(n.global),
        );
        let edit = Edit {
            id,
            parent: n.parent,
            next_parent: parent,
            before: n.local,
            after: local,
        };
        Self::link(w, edit, true)?;
        History::push(w, Entry::Pose(Arc::from([edit])));
        Ok(())
    }
    fn link(w: &mut World, e: Edit, forward: bool) -> Result<()> {
        let (from, parent, old, local) = if forward {
            (e.parent, e.next_parent, e.before, e.after)
        } else {
            (e.next_parent, e.parent, e.after, e.before)
        };
        let n = w.get::<Node>(e.id).context("节点已删除")?;
        ensure!(n.parent == from && n.local == old, "重挂时节点已被修改");
        let mut seen = HashSet::from([e.id]);
        let mut cursor = parent;
        while let Some(p) = cursor {
            ensure!(seen.insert(p), "不能挂到自身或后代");
            cursor = w.get::<Node>(p).context("父节点已删除")?.parent;
        }
        let basis = parent
            .map(|p| w.get::<Node>(p).unwrap().global)
            .unwrap_or(Mat4::IDENTITY);
        ensure!(
            local.is_finite() && local.inverse().is_finite() && basis.inverse().is_finite(),
            "重挂需要可逆变换"
        );
        let composed = basis * local;
        ensure!(
            composed
                .to_cols_array()
                .into_iter()
                .zip(n.global.to_cols_array())
                .all(|(a, b)| (a - b).abs() <= 1e-5 * b.abs().max(1.)),
            "父级已变化或重挂精度不足"
        );
        modifiers::author(w, e.id, local);
        w.get_mut::<Node>(e.id).unwrap().parent = parent;
        w.init_resource::<HierarchyRevision>();
        let mut revision = w.resource_mut::<HierarchyRevision>();
        revision.0 = revision.0.wrapping_add(1);
        Ok(())
    }
    pub fn begin(&self, w: &mut World, id: Entity) -> Result<()> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "当前文档正在编辑");
        let n = w.get::<Node>(id).context("实体缺少位姿")?;
        let edit = Edit {
            id,
            parent: n.parent,
            next_parent: n.parent,
            before: n.local,
            after: n.local,
        };
        let drag = Drag::new(w, edit)?;
        w.resource_mut::<History>().drag = Some(drag);
        Ok(())
    }
    pub fn preview(&self, w: &mut World, m: Mat4) -> Result<Vec<Entity>> {
        ensure!(w.contains_resource::<History>(), "请先开始变换");
        w.resource_scope(|w, mut h: bevy_ecs::prelude::Mut<History>| {
            h.drag.as_mut().context("请先开始变换")?.apply(w, m)
        })
    }
    /// 仅修改局部位移，保留镜像、非均匀缩放以及导入的剪切。
    pub fn translate_to(&self, w: &mut World, p: Vec3) -> Result<Vec<Entity>> {
        let mut m = w
            .get_resource::<History>()
            .and_then(|h| h.drag.as_ref())
            .context("请先开始变换")?
            .edit
            .after;
        m.w_axis = p.extend(1.);
        self.preview(w, m)
    }
    pub fn commit(&self, w: &mut World) -> Result<()> {
        let h = w.get_resource::<History>().context("请先开始变换")?;
        let e = h.drag.as_ref().context("请先开始变换")?.edit;
        let node = w.get::<Node>(e.id).context("节点已删除")?;
        ensure!(
            node.parent == e.parent && node.local == e.after,
            "提交时位姿已被其他系统修改"
        );
        w.resource_mut::<History>().drag = None;
        if e.before != e.after {
            History::push(w, Entry::Pose(Arc::from([e])));
        }
        Ok(())
    }
    pub fn cancel(&self, w: &mut World) -> Result<Vec<Entity>> {
        let m = w
            .get_resource::<History>()
            .and_then(|h| h.drag.as_ref())
            .context("请先开始变换")?
            .edit
            .before;
        let ids = self.preview(w, m)?;
        w.resource_mut::<History>().drag = None;
        Ok(ids)
    }
}

#[cfg(test)]
#[path = "../tests/unit/transforms.rs"]
mod tests;
