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
mod camera;
pub mod clip_edit;
pub mod clips;
pub(crate) mod drawings;
pub mod lights;
pub mod modifiers;
pub mod operation;
pub use camera::{CameraEdit, active_camera};

/// 活动相机与已记机位都只能作为叶节点。
pub fn is_camera(w: &World, id: Entity) -> bool {
    active_camera(w) == Some(id) || w.get::<crate::camera::Bookmark>(id).is_some()
}
pub(crate) use camera::{camera_frame, camera_snapshot};
mod tree;
pub(crate) use history::Parked;
pub(crate) use tree::{batch_ids, remember_paste};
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
/// 单次操作的枢轴策略。固定模式保留调用方原有的省略值，中心模式从同一批根快照取值。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PivotMode {
    #[default]
    Fixed,
    SelectionCenter,
}

impl PivotMode {
    pub fn validate(self, point: Option<[f32; 3]>) -> Result<()> {
        ensure!(
            self == Self::Fixed || point.is_none(),
            "选集中心模式不能同时指定 pivot 坐标"
        );
        Ok(())
    }
}

// 查询与编辑同用这个累加器。编辑已有根快照，计算时不再解析句柄和向上遍历。
struct OriginBounds {
    min: Vec3,
    max: Vec3,
}

impl OriginBounds {
    fn new() -> Self {
        Self {
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
        }
    }
    fn include(&mut self, global: Mat4) -> Result<()> {
        let p = global.w_axis.truncate();
        ensure!(p.is_finite(), "世界位置必须有限");
        self.min = self.min.min(p);
        self.max = self.max.max(p);
        Ok(())
    }
    fn center(self) -> [f32; 3] {
        // 非空、无环的选集必有根。同号极值直接相加会溢出，双精度求中点后再转回场景精度。
        ((self.min.as_dvec3() + self.max.as_dvec3()) * 0.5)
            .as_vec3()
            .to_array()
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

/// 一次连续数值调节的身份。面板在拖动或输入焦点期间复用同一个值，松手或失焦后丢弃；
/// 脚本和单击操作不共享身份。只有同一身份、同一目标且前后连续的记录才合并为一步撤销。
#[derive(Clone, Default)]
pub struct LiveGesture(Arc<()>);

impl LiveGesture {
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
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
    navigation: Option<camera::Gesture>,
    world_drag: Option<WorldDrag>,
    clip_drag: Option<clips::BoundaryDrag>,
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
        Self::evaluate(w, order, PoseSource::Document(roots), forward)
    }
    // 编辑直接发布局部基，动画只在传播时覆盖采样节点，保留 Node.local 供下次编辑。
    fn evaluate(
        w: &mut World,
        order: &[Step],
        source: PoseSource<'_>,
        forward: bool,
    ) -> Result<Vec<Entity>> {
        let mut globals = Vec::<Mat4>::with_capacity(order.len());
        let mut writes = Vec::with_capacity(order.len());
        for (index, step) in order.iter().enumerate() {
            let (id, parent) = (step.id, step.parent);
            let node = w.get::<Node>(id).context("节点已删除")?;
            ensure!(node.parent == parent, "层级已变化");
            let edit = source.edit(index, forward);
            let m = if let Some((from, local)) = edit {
                ensure!(node.local == from, "变换被其他系统修改");
                ensure!(
                    local.is_finite() && local.row(3) == glam::Vec4::W,
                    "需要有限的仿射变换"
                );
                local
            } else {
                match source {
                    PoseSource::Animation(sample) => sample.get(&id).copied().unwrap_or(node.local),
                    _ => node.local,
                }
            };
            let global = match (step.parent_slot, parent) {
                (Some(slot), _) => globals[slot] * m,
                (None, Some(p)) => {
                    // 森林外的父级只出现在根上。世界拖动已在本次采样前按父级核对。
                    let basis = match source {
                        PoseSource::World(drag) => drag.parent_space(index).global,
                        _ => w.get::<Node>(p).context("父节点已删除")?.global,
                    };
                    basis * m
                }
                (None, None) => m,
            };
            ensure!(global.is_finite(), "世界变换溢出");
            globals.push(global);
            if (edit.is_some() && node.local != m) || node.global != global {
                if is_camera(w, id) {
                    camera_frame(global)?;
                }
                writes.push(index);
            }
        }
        let visibility = clips::moving(w, &writes, order, &globals)?;
        // 数值与层级全部通过后才写回。后代只需要更新世界矩阵。
        let mut changed = Vec::with_capacity(writes.len());
        for i in writes {
            let id = order[i].id;
            if let Some((_, local)) = source.edit(i, forward) {
                modifiers::author(w, id, local, globals[i]);
            } else {
                w.get_mut::<Node>(id).unwrap().global = globals[i];
            }
            changed.push(id);
        }
        if let Some(next) = visibility {
            w.insert_resource(next);
        }
        Ok(changed)
    }
}

enum PoseSource<'a> {
    Document(&'a [Edit]),
    Animation(&'a HashMap<Entity, Mat4>),
    World(&'a WorldDrag),
}

impl PoseSource<'_> {
    // 编辑和回放共用一套冲突检查与传播。拖动只暂存目标局部矩阵，
    // 不为每个根、每一帧复制实体、父边和两份完整矩阵。
    fn edit(&self, index: usize, forward: bool) -> Option<(Mat4, Mat4)> {
        let (a, b) = match self {
            Self::Document(roots) => {
                let e = roots.get(index)?;
                (e.before, e.after)
            }
            Self::World(drag) => (drag.roots.get(index)?.after, drag.targets[index]),
            Self::Animation(_) => return None,
        };
        Some(if forward { (a, b) } else { (b, a) })
    }
}

// 只存活到这次手势结束。不同实体即使矩阵相等也不能共享冲突检查。
struct ParentSpace {
    id: Entity,
    global: Mat4,
    inverse: glam::Affine3A,
}

struct RootBasis {
    global: Mat4,
    parent: Option<usize>,
}

struct WorldDrag {
    roots: Vec<Edit>,
    bases: Vec<RootBasis>,
    parents: Vec<ParentSpace>,
    targets: Vec<Mat4>,
    order: Vec<Step>,
}
impl History {
    fn idle(&self) -> bool {
        !self.preview
            && self.drag.is_none()
            && self.world_drag.is_none()
            && self.clip_drag.is_none()
    }
}
// 只走选项及其祖先。查中心和实际拖动必须用同一组根，不能把已随父级移动的节点再算一次。
pub(crate) fn for_each_root(
    w: &World,
    ids: &[Entity],
    mut visit: impl FnMut(Entity, &Node) -> Result<()>,
) -> Result<()> {
    ensure!(!ids.is_empty(), "需要选择实体");
    let selected: HashSet<_> = ids.iter().copied().collect();
    // 只记本次扫描的祖先路径。None 表示当前还在向上走，Some 表示从该节点
    // （含自身）到树顶是否有选中项。遇到已完成的路径就能复用整段结果。
    let mut covered = HashMap::<Entity, Option<bool>>::new();
    let mut path = Vec::new();
    for &id in &selected {
        let node = w.get::<Node>(id).context("节点已删除")?;
        let mut cursor = node.parent;
        let mut inherited = false;
        while let Some(p) = cursor {
            use std::collections::hash_map::Entry;
            match covered.entry(p) {
                Entry::Occupied(state) => {
                    inherited = state.get().context("层级循环")?;
                    break;
                }
                Entry::Vacant(slot) => {
                    slot.insert(None);
                    path.push(p);
                    cursor = w.get::<Node>(p).context("父节点已删除")?.parent;
                }
            }
        }
        // 先算高层，再向下回填。节点自身入选只覆盖它的后代，不排除自身。
        while let Some(p) = path.pop() {
            inherited |= selected.contains(&p);
            covered.insert(p, Some(inherited));
        }
        if !inherited {
            visit(id, node)?;
        }
    }
    Ok(())
}

impl WorldDrag {
    fn capture(w: &mut World, ids: &[Entity]) -> Result<Self> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let mut bases = Vec::new();
        let mut edits = Vec::new();
        let mut parents = Vec::new();
        let mut slots = HashMap::new();
        for_each_root(w, ids, |id, n| {
            let parent = if let Some(p) = n.parent {
                use std::collections::hash_map::Entry;
                Some(match slots.entry(p) {
                    Entry::Occupied(slot) => *slot.get(),
                    Entry::Vacant(slot) => {
                        let global = w.get::<Node>(p).context("父节点已删除")?.global;
                        let inverse = glam::Affine3A::from_mat4(global).inverse();
                        ensure!(inverse.is_finite(), "父级不可逆");
                        let index = parents.len();
                        parents.push(ParentSpace {
                            id: p,
                            global,
                            inverse,
                        });
                        slot.insert(index);
                        index
                    }
                })
            } else {
                None
            };
            bases.push(RootBasis {
                global: n.global,
                parent,
            });
            edits.push(Edit {
                id,
                parent: n.parent,
                next_parent: n.parent,
                before: n.local,
                after: n.local,
            });
            Ok(())
        })?;
        let order = Drag::forest(w, &edits)?;
        Ok(Self {
            roots: edits,
            bases,
            parents,
            targets: Vec::new(),
            order,
        })
    }

    fn parent_space(&self, index: usize) -> &ParentSpace {
        &self.parents[self.bases[index].parent.expect("有外部父节点的选中根")]
    }

    fn center(&self) -> Result<[f32; 3]> {
        let mut bounds = OriginBounds::new();
        for basis in &self.bases {
            bounds.include(basis.global)?;
        }
        Ok(bounds.center())
    }

    fn apply_once<T>(
        mut self,
        w: &mut World,
        delta: Mat4,
        gesture: Option<LiveGesture>,
        sync: impl FnMut(&mut World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        let status = self.sample(w, delta, sync)?;
        self.commit(w, gesture);
        Ok(status)
    }

    // 每一帧从按下时的基准求目标；与上一帧的差异只用于提交和失败恢复。
    fn sample<T>(
        &mut self,
        w: &mut World,
        delta: Mat4,
        mut sync: impl FnMut(&mut World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            delta.is_finite() && delta.row(3) == glam::Vec4::W && delta.inverse().is_finite(),
            "需要可逆仿射增量"
        );
        for space in &self.parents {
            ensure!(
                w.get::<Node>(space.id).map(|n| n.global) == Some(space.global),
                "拖动期间父级已变化"
            );
        }
        self.targets.clear();
        self.targets.reserve(self.roots.len());
        for (root, basis) in self.roots.iter().zip(&self.bases) {
            let after = if delta == Mat4::IDENTITY {
                root.before
            } else if let Some(slot) = basis.parent {
                // 保留原先的乘法顺序，避免在大坐标或镜像装配中改变舍入。
                let target = glam::Affine3A::from_mat4(delta * basis.global);
                Mat4::from(self.parents[slot].inverse * target)
            } else {
                delta * basis.global
            };
            ensure!(
                after.is_finite() && after.inverse().is_finite(),
                "世界变换不可逆"
            );
            self.targets.push(after);
        }
        let order = &self.order;
        let changed = Drag::evaluate(w, order, PoseSource::World(self), true)?;
        let status = match sync(w, &changed) {
            Ok(v) => v,
            Err(err) => {
                Drag::evaluate(w, order, PoseSource::World(self), false)?;
                sync(w, &changed)?;
                return Err(err);
            }
        };
        for (root, &after) in self.roots.iter_mut().zip(&self.targets) {
            root.after = after;
        }
        Ok(status)
    }
    fn commit(mut self, w: &mut World, gesture: Option<LiveGesture>) {
        self.roots.retain(|e| e.before != e.after);
        if !self.roots.is_empty() {
            History::push(w, Entry::Pose(self.roots.into(), gesture));
        }
    }
}
impl Transforms {
    /// 拖动或动画预览时，世界矩阵不代表已提交的编辑基。
    pub fn editing_idle(&self, w: &World) -> bool {
        w.get_resource::<History>().is_none_or(History::idle)
    }

    /// 保留输入顺序。未给枢轴的手势仍使用首项，不受后续根节点去重影响。
    pub fn resolve_selection(
        &self,
        w: &World,
        handles: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Vec<Entity>> {
        handles
            .into_iter()
            .map(|s| self.resolve(w, s.as_ref()))
            .collect()
    }

    pub fn selection_center_handles(
        &self,
        w: &World,
        handles: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<[f32; 3]> {
        self.selection_center(w, &self.resolve_selection(w, handles)?)
    }

    /// 选中根的世界原点沿各轴取范围中点，不依赖网格或渲染缓存。仅在请求时读当前姿态。
    pub fn selection_center(&self, w: &World, ids: &[Entity]) -> Result<[f32; 3]> {
        let mut bounds = OriginBounds::new();
        for_each_root(w, ids, |_, node| bounds.include(node.global))?;
        Ok(bounds.center())
    }

    /// 世界增量统一左乘，选中的后代只经父节点传播。提交回调失败时保留原有重做栈。
    pub fn world_batch<T>(
        &self,
        w: &mut World,
        ids: &[Entity],
        delta: Mat4,
        mut sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        WorldDrag::capture(w, ids)?
            .apply_once(w, delta, None, |world, changed| sync(world, changed))
    }

    /// 面板连续手势：同一手势内的相邻世界增量在历史中合并为一步撤销。
    pub fn world_batch_live<T>(
        &self,
        w: &mut World,
        ids: &[Entity],
        delta: Mat4,
        gesture: &LiveGesture,
        sync: impl FnMut(&mut World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        WorldDrag::capture(w, ids)?.apply_once(w, delta, Some(gesture.clone()), sync)
    }

    /// 编辑时读取快照中的世界原点；中间没有可供另一条命令改变选集姿态的间隙。
    pub fn world_edit<T>(
        &self,
        w: &mut World,
        ids: &[Entity],
        mut edit: WorldEdit,
        mode: PivotMode,
        mut sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        if mode == PivotMode::Fixed {
            return self.world_batch(w, ids, edit.matrix()?, sync);
        }
        mode.validate(edit.pivot)?;
        let drag = WorldDrag::capture(w, ids)?;
        edit.pivot = Some(drag.center()?);
        drag.apply_once(w, edit.matrix()?, None, |world, changed| {
            sync(world, changed)
        })
    }

    /// 面板世界增量的实时采样：每次从当前文档重新取枢轴和根快照，连续手势合并为一步撤销。
    pub fn world_edit_live<T>(
        &self,
        w: &mut World,
        ids: &[Entity],
        mut edit: WorldEdit,
        mode: PivotMode,
        gesture: &LiveGesture,
        sync: impl FnMut(&mut World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        if mode == PivotMode::Fixed {
            return self.world_batch_live(w, ids, edit.matrix()?, gesture, sync);
        }
        mode.validate(edit.pivot)?;
        let drag = WorldDrag::capture(w, ids)?;
        edit.pivot = Some(drag.center()?);
        drag.apply_once(w, edit.matrix()?, Some(gesture.clone()), sync)
    }
    /// 只有完整快照与中心都成功后才发布会话。后续采样不再计算中心。
    pub(crate) fn begin_centered(&self, w: &mut World, ids: &[Entity]) -> Result<[f32; 3]> {
        let drag = WorldDrag::capture(w, ids)?;
        let pivot = drag.center()?;
        w.resource_mut::<History>().world_drag = Some(drag);
        Ok(pivot)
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
        mut sync: impl FnMut(&World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        ensure!(w.contains_resource::<History>(), "尚未开始拖动");
        w.resource_scope(|w, mut h: bevy_ecs::prelude::Mut<History>| {
            h.world_drag
                .as_mut()
                .context("尚未开始拖动")?
                .sample(w, delta, |world, changed| sync(world, changed))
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
            drag.commit(w, None);
        }
        Ok(())
    }
    /// 改挂只改变局部基与父边，世界矩阵以及子树保持原值，避免无意义的 GPU 更新。
    pub fn reparent(&self, w: &mut World, id: Entity, parent: Option<Entity>) -> Result<()> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let n = w.get::<Node>(id).context("节点已删除")?;
        ensure!(!parent.is_some_and(|p| is_camera(w, p)), "相机是叶节点");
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
        History::push(w, Entry::Pose(Arc::from([edit]), None));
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
        modifiers::author(w, e.id, local, n.global);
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
            History::push(w, Entry::Pose(Arc::from([e]), None));
        }
        Ok(())
    }

    /// 面板实时位姿：把按手势起点基矩阵求出的绝对局部矩阵写入文档，
    /// 同一手势内的连续采样在历史中合并为一步撤销。同步失败时恢复原矩阵且不写历史。
    pub fn edit_local_live<T>(
        &self,
        w: &mut World,
        id: Entity,
        next: Mat4,
        gesture: &LiveGesture,
        mut sync: impl FnMut(&mut World, &[Entity]) -> Result<T>,
    ) -> Result<T> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动或预览");
        ensure!(
            next.is_finite() && next.row(3) == glam::Vec4::W && next.inverse().is_finite(),
            "变换需要有限且可逆的仿射矩阵"
        );
        let n = w.get::<Node>(id).context("节点已移除")?;
        let edit = Edit {
            id,
            parent: n.parent,
            next_parent: n.parent,
            before: n.local,
            after: n.local,
        };
        let mut drag = Drag::new(w, edit)?;
        let changed = drag.apply(w, next)?;
        match sync(w, &changed) {
            Ok(status) => {
                let e = drag.edit;
                let node = w.get::<Node>(id).context("节点已删除")?;
                ensure!(
                    node.parent == e.parent && node.local == e.after,
                    "提交时位姿已被其他系统修改"
                );
                if e.before != e.after {
                    History::push(w, Entry::Pose(Arc::from([e]), Some(gesture.clone())));
                }
                Ok(status)
            }
            Err(err) => {
                let restored = drag.apply(w, edit.before)?;
                sync(w, &restored)?;
                Err(err)
            }
        }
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
