//! 多选建组与实体树拖放。发起时冻结文档、层级与选集版本；执行时整批只读预检，
//! 全部通过后一次写入或回滚、只写一条历史。世界矩阵、实体身份、组件与修改器保持原样。
use super::{
    History, Node, Parked, SceneChange, Transforms, is_camera, modifiers,
    operation::{Operation, Outcome, Publish, Request},
    tree,
};
use crate::{
    gizmos::markers::ModelBox,
    hierarchy::{Forest, Reorganized, SelectionSnapshot, Sibling, Trees},
    native::Label,
};
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::{
    entity_disabling::Disabled,
    prelude::{Entity, Mut, World},
    world::WorldId,
};
use glam::{Affine3A, Mat4, Vec3};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// 拖放落点。`Before`/`After` 与目标同父、紧邻目标；`Inside` 追加为目标的最后一个孩子；
/// `Root` 追加到根层末尾。多选按真实树序保持相对顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropAt {
    Before(Entity),
    Inside(Entity),
    After(Entity),
    Root,
}

/// 以名称建组：有效根移入新组，组挂在它们原父级的最近公共祖先下、首个相关分支处。
/// 原点优先取所选分支的几何包围盒中心，没有几何时取根原点范围中心。
pub fn group(w: &World, ids: &[Entity], name: &str) -> Operation {
    let trees = Trees;
    Operation::document(Group {
        world: w.id(),
        tree: trees.revision(w),
        display: crate::display::revision(w),
        selection: trees.selection_revision(w),
        ids: ids.to_vec(),
        name: name.to_owned(),
    })
}

/// 把有效根移到 `at` 指定的位置；保持世界矩阵，只改父边、局部矩阵和兄弟顺序。
pub fn relocate(w: &World, ids: &[Entity], at: DropAt) -> Operation {
    Operation::document(Relocate::new(w, ids, at, true))
}

/// 按实体句柄改父级不依赖文档选集，重放也不能抢走人的新选择。
pub(super) fn reparent_one(w: &mut World, id: Entity, parent: Option<Entity>) -> Result<()> {
    let at = parent.map_or(DropAt::Root, DropAt::Inside);
    let request = Relocate::new(w, &[id], at, false);
    Box::new(request).execute(&Transforms, w, &mut |_, _| Ok((0, false)))?;
    Ok(())
}

impl Relocate {
    fn new(w: &World, ids: &[Entity], at: DropAt, follow_selection: bool) -> Self {
        Self {
            world: w.id(),
            tree: Trees.revision(w),
            display: crate::display::revision(w),
            selection: follow_selection.then(|| Trees.selection_revision(w)),
            ids: ids.to_vec(),
            at,
        }
    }
}

struct Group {
    world: WorldId,
    tree: u64,
    display: u64,
    selection: u64,
    ids: Vec<Entity>,
    name: String,
}

struct Relocate {
    world: WorldId,
    tree: u64,
    display: u64,
    selection: Option<u64>,
    ids: Vec<Entity>,
    at: DropAt,
}

/// 新建组实体的身份与初始位姿；撤销时停放，重做时按同一身份恢复。
struct Created {
    id: Entity,
    parent: Option<Entity>,
    local: Mat4,
    global: Mat4,
}

/// 一个有效根的前后父边与局部矩阵。世界矩阵始终不变，用于核对外部修改。
struct RootMove {
    id: Entity,
    from_parent: Option<Entity>,
    from_local: Mat4,
    to_parent: Option<Entity>,
    to_local: Mat4,
    global: Mat4,
    /// 手动变换的重置基随父级换算；同父纯排序保持为空。
    basis: modifiers::Rebase,
}

/// 同父子项显式先后的一次改写；`None` 表示当时没有 `Sibling` 组件。
struct OrderEdit {
    id: Entity,
    before: Option<u64>,
    after: Option<u64>,
}

/// 一条可回放的建组或拖放记录。`created` 为 Some 时同时拥有新组实体的停放与恢复。
pub(super) struct Edit {
    created: Option<Created>,
    moves: Vec<RootMove>,
    orders: Vec<OrderEdit>,
    // 只有人工建组在重做时选中新组。协作建组和重挂都保留人的选区。
    select_created: bool,
    selection: Option<SelectionSnapshot>,
}

fn frozen(
    w: &World,
    world: WorldId,
    tree: u64,
    display: u64,
    selection: Option<u64>,
) -> Result<()> {
    ensure!(w.id() == world, "文档已切换");
    // 建组与重挂都可能跨帧等待继承预览确认；过期的预览不能授权新规则下的移动。
    ensure!(
        crate::display::revision(w) == display,
        "显示状态已变化，请重新预览"
    );
    let trees = Trees;
    ensure!(
        trees.revision(w) == tree && selection.is_none_or(|s| trees.selection_revision(w) == s),
        "选区或层级已变化，请重新操作"
    );
    Ok(())
}

/// 活动节点：有 Node，且没有被停放或被外部停用。
fn active(w: &World, id: Entity) -> bool {
    w.get::<Node>(id).is_some() && w.get::<Parked>(id).is_none() && w.get::<Disabled>(id).is_none()
}

/// 目标是否就是有效根之一或其后代：这类落点会形成循环。
fn descends_from(w: &World, t: Entity, roots: &[Entity]) -> Result<bool> {
    let mut seen = HashSet::new();
    let mut cursor = Some(t);
    while let Some(id) = cursor {
        if roots.contains(&id) {
            return Ok(true);
        }
        ensure!(seen.insert(id), "层级存在循环");
        cursor = w.get::<Node>(id).context("节点已删除")?.parent;
    }
    Ok(false)
}

/// 原父级的最近公共祖先；`None` 是虚拟根层。
fn lca(w: &World, parents: &[Option<Entity>]) -> Result<Option<Entity>> {
    // 从根侧对齐公共路径，逐条截短。原始父链已经由 branch_roots 排除了环，
    // 同一父级只处理一次；空间用量不随所选分支的深度总和增长。
    let mut visited = HashSet::new();
    let mut prefix = Vec::new();
    let mut path = Vec::new();
    // 成环兜底用实体槽位总数：`World::entity_count` 每次遍历全部实体，不能按父级重复调用。
    let slots = w.entities().len() as usize;
    for &parent in parents {
        let Some(parent) = parent else {
            return Ok(None);
        };
        if !visited.insert(parent) {
            continue;
        }
        path.clear();
        let mut cursor = Some(parent);
        while let Some(id) = cursor {
            ensure!(path.len() < slots, "层级存在循环");
            path.push(id);
            cursor = w.get::<Node>(id).context("父节点已删除")?.parent;
        }
        if visited.len() == 1 {
            prefix.extend(path.iter().rev().copied());
        } else {
            let len = prefix
                .iter()
                .zip(path.iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            if len == 0 {
                return Ok(None);
            }
            prefix.truncate(len);
        }
    }
    Ok(prefix.last().copied())
}

/// 建组时新组要挂到的父级：有效根原父级的最近公共祖先，`None` 为根层。
/// 预检、执行以及建组前检查其他机位显隐影响共用这一处。
pub fn group_parent(w: &World, roots: &[Entity]) -> Result<Option<Entity>> {
    ensure!(!roots.is_empty(), "需要选择实体");
    let parents: Vec<Option<Entity>> = roots
        .iter()
        .map(|&id| w.get::<Node>(id).map(|n| n.parent))
        .collect::<Option<_>>()
        .context("节点已删除")?;
    lca(w, &parents)
}

/// 按真实树序（Forest 前序）排列的父子去重有效根。
fn ordered_roots(w: &mut World, ids: &[Entity]) -> Result<Vec<Entity>> {
    ensure!(!ids.is_empty(), "需要选择实体");
    ensure!(ids.iter().all(|&id| active(w, id)), "节点已删除");
    let mut roots = Transforms.branch_roots(w, ids)?;
    ensure!(!roots.is_empty(), "需要选择实体");
    Trees.get(w);
    ensure!(
        w.resource::<Forest>().sort_roots(w, &mut roots),
        "节点已删除"
    );
    Ok(roots)
}

/// 从 root 沿父链向上，`parent` 的直接孩子中通往 root 的那个。
fn top_child(w: &World, root: Entity, parent: Option<Entity>) -> Result<Entity> {
    let mut cursor = root;
    let mut seen = HashSet::new();
    loop {
        let node = w.get::<Node>(cursor).context("节点已删除")?;
        if node.parent == parent {
            return Ok(cursor);
        }
        ensure!(seen.insert(cursor), "层级存在循环");
        cursor = node.parent.context("层级已变化")?;
    }
}

/// 撤销父级变换时子项会重新传播，世界矩阵允许与重挂时相同的计算误差；
/// 局部矩阵是原样保存的，仍按精确值核对，防止覆盖其他编辑。
fn same_world(actual: Mat4, expected: Mat4) -> bool {
    actual
        .to_cols_array()
        .into_iter()
        .zip(expected.to_cols_array())
        .all(|(a, b)| (a - b).abs() <= 1e-5 * b.abs().max(1.))
}

/// 组的原点：优先所选分支实际几何的包围盒中心，没有几何时取根原点范围中心。
fn group_origin(w: &mut World, roots: &[Entity]) -> Result<Vec3> {
    let center = match ModelBox::selection(&Trees, w, roots) {
        Some(bounds) => bounds
            .transform
            .transform_point3((bounds.min + bounds.max) * 0.5),
        None => Vec3::from(Transforms.selection_center(w, roots)?),
    };
    ensure!(center.is_finite(), "世界位置必须有限");
    Ok(center)
}

impl Edit {
    /// 只读校验全部父边改写；同父且同局部的根只改顺序，不参与核对。
    fn verify_moves(&self, w: &World, forward: bool) -> Result<()> {
        for m in &self.moves {
            if m.from_parent == m.to_parent && m.from_local == m.to_local {
                continue;
            }
            let (parent_want, local_want) = if forward {
                (m.from_parent, m.from_local)
            } else {
                (m.to_parent, m.to_local)
            };
            let n = w.get::<Node>(m.id).context("节点已删除")?;
            ensure!(
                n.parent == parent_want && n.local == local_want && same_world(n.global, m.global),
                "节点层级或位姿已变化"
            );
            m.basis.verify(w, m.id, forward)?;
        }
        Ok(())
    }

    /// 只读校验全部兄弟顺序改写。
    fn verify_orders(&self, w: &World, forward: bool) -> Result<()> {
        for e in &self.orders {
            let want = if forward { e.before } else { e.after };
            ensure!(
                w.get_entity(e.id).is_ok() && w.get::<Sibling>(e.id).map(|s| s.0) == want,
                "层级顺序已变化"
            );
        }
        Ok(())
    }

    /// 只读校验新建组的停放/恢复条件；不在这里修改任何实体。
    fn verify_group(&self, w: &World, forward: bool) -> Result<()> {
        let Some(c) = &self.created else {
            return Ok(());
        };
        if forward {
            ensure!(w.get::<Node>(c.id).is_none(), "已撤销的组被其他系统修改");
            let parked = w.get::<Parked>(c.id).context("建组记录已失效")?;
            ensure!(
                parked.0.parent == c.parent
                    && parked.0.local == c.local
                    && same_world(parked.0.global, c.global),
                "组位姿已变化"
            );
            ensure!(w.get::<Disabled>(c.id).is_some(), "建组记录已失效");
        } else {
            let n = w.get::<Node>(c.id).context("组已删除")?;
            ensure!(
                n.parent == c.parent && n.local == c.local && same_world(n.global, c.global),
                "组被其他系统修改"
            );
            ensure!(w.get::<Disabled>(c.id).is_none(), "组被其他系统停用");
            // 组的孩子必须全部是这次要移出的有效根。
            let leaving: HashSet<Entity> = self
                .moves
                .iter()
                .filter(|m| m.to_parent == Some(c.id))
                .map(|m| m.id)
                .collect();
            let extra = w.iter_entities().any(|entity| {
                entity
                    .get::<Node>()
                    .is_some_and(|n| n.parent == Some(c.id) && !leaving.contains(&entity.id()))
            });
            ensure!(!extra, "组仍有子项");
        }
        Ok(())
    }

    fn verify(&self, w: &World, forward: bool) -> Result<()> {
        self.verify_moves(w, forward)?;
        self.verify_orders(w, forward)?;
        self.verify_group(w, forward)?;
        Ok(())
    }

    /// 写入阶段不返回错误：调用前必须已通过同一方向的 `verify`。
    fn write(&self, w: &mut World, forward: bool) {
        // 新组插入/停放会触发 Node 钩子。必须在写入前采集版本，才能识别仍可增量修补的森林。
        let previous = Trees.revision(w);
        if forward && let Some(c) = &self.created {
            let mut entity = w.entity_mut(c.id);
            let (Parked(node), _) = entity.take::<(Parked, Disabled)>().expect("已核对");
            entity.insert(node);
        }
        self.write_moves(w, forward);
        if !forward && let Some(c) = &self.created {
            let mut entity = w.entity_mut(c.id);
            let node = entity.take::<Node>().expect("已核对");
            entity.insert((Parked(node), Disabled));
        }
        self.write_orders(w, forward);
        self.touch(w, forward, previous);
    }

    /// 兄弟顺序或父边变化后使 Forest 与实体树缓存失效。缓存的森林若正对应事务开始前的
    /// 版本，就把这次改动就地同步进去，免得下一次读取为一次局部拖放重建十万节点；
    /// 缓存缺失或已经过期时仍按版本失效，由下一次读取照常重建。
    fn touch(&self, w: &mut World, forward: bool, previous: u64) {
        let mut revision = w.get_resource_or_init::<super::HierarchyRevision>();
        // 纯重挂没有触发组件钩子时，才需要在这里推进版本。
        if revision.0 == previous {
            revision.0 = previous.wrapping_add(1);
        }
        let next = revision.0;
        if !w
            .get_resource::<Forest>()
            .is_some_and(|tree| tree.revision == previous)
        {
            return;
        }
        let moves: Vec<(Entity, Option<Entity>)> = self
            .moves
            .iter()
            .map(|m| (m.id, if forward { m.to_parent } else { m.from_parent }))
            .collect();
        let ordered: Vec<Entity> = self.orders.iter().map(|e| e.id).collect();
        let ranks: HashMap<Entity, u64> = self
            .orders
            .iter()
            .filter_map(|e| (if forward { e.after } else { e.before }).map(|rank| (e.id, rank)))
            .collect();
        let created = self.created.as_ref().map(|c| c.id);
        let (added, removed) = if forward {
            (created, None)
        } else {
            (None, created)
        };
        let edit = Reorganized {
            revision: next,
            added,
            removed,
            moves: &moves,
            ordered: &ordered,
            ranks: &ranks,
        };
        w.resource_scope(|w, mut forest: Mut<Forest>| {
            forest.reorganize(w, &edit);
        });
    }

    fn write_moves(&self, w: &mut World, forward: bool) {
        for m in &self.moves {
            if m.from_parent == m.to_parent && m.from_local == m.to_local {
                continue;
            }
            let (parent, local) = if forward {
                (m.to_parent, m.to_local)
            } else {
                (m.from_parent, m.from_local)
            };
            m.basis.install(w, m.id, forward);
            let mut node = w.get_mut::<Node>(m.id).expect("已核对");
            node.local = local;
            node.parent = parent;
        }
    }

    fn write_orders(&self, w: &mut World, forward: bool) {
        for e in &self.orders {
            let to = if forward { e.after } else { e.before };
            let mut entity = w.get_entity_mut(e.id).expect("已核对");
            match to {
                Some(rank) => {
                    entity.insert(Sibling(rank));
                }
                None => {
                    entity.remove::<Sibling>();
                }
            }
        }
    }

    /// 建组首次提交也先停放，借用和重做相同的预检、发布与回滚。
    fn commit(self, w: &mut World, publish: &mut Publish<'_>) -> Result<Outcome> {
        let created = self.created.as_ref().map(|c| c.id);
        let update = match self.publish(w, true, publish) {
            Ok(update) => update,
            Err(err) => {
                self.discard(w);
                return Err(err);
            }
        };
        // 协作建组或跨层移动可能让主项不再属于旧范围；先跟到新父级，
        // 不然 sync_scope 会把它当作越界项直接清掉。
        if !self.select_created
            && let Some(selection) = &self.selection
            && selection.primary != Trees.selected(w)
        {
            Trees.restore_selection(w, selection);
        }
        History::push(w, super::history::Entry::Organize(Arc::new(self)));
        Ok(Outcome { created, update })
    }

    fn publish<T>(
        &self,
        w: &mut World,
        forward: bool,
        sync: &mut (impl FnMut(&mut World, SceneChange) -> Result<T> + ?Sized),
    ) -> Result<T> {
        self.verify(w, forward)?;
        self.write(w, forward);
        let change = match &self.created {
            Some(c) if forward => SceneChange::Inserted(c.id),
            Some(c) => SceneChange::Removed(c.id),
            None => SceneChange::Poses(Vec::new()),
        };
        // 结构发布按约定是原子的：显隐求值与渲染同步同进同退，失败只恢复文档，
        // 不再发送第二次相反的通知。
        match super::clips::structure(w, |w| sync(w, change)) {
            Ok(value) => Ok(value),
            Err(err) => {
                self.write(w, !forward);
                Err(err)
            }
        }
    }

    pub(super) fn replay<T>(
        &self,
        w: &mut World,
        redo: bool,
        sync: &mut impl FnMut(&mut World, SceneChange) -> Result<T>,
    ) -> Result<T> {
        let value = self.publish(w, redo, sync)?;
        if redo
            && self.select_created
            && let Some(group) = &self.created
        {
            Trees.restore_selection(
                w,
                &SelectionSnapshot {
                    primary: Some(group.id),
                    members: vec![group.id],
                    candidates: None,
                },
            );
        } else if let Some(selection) = &self.selection {
            Trees.restore_selection(w, selection);
        }
        Ok(value)
    }

    /// 放弃重做分支时回收仅供重做保留的组实体。
    pub(super) fn discard(&self, w: &mut World) {
        if let Some(c) = &self.created
            && w.get::<Parked>(c.id).is_some()
        {
            w.despawn(c.id);
        }
    }
}

impl Request for Group {
    fn validate(&self, _api: &Transforms, w: &World) -> Result<()> {
        frozen(w, self.world, self.tree, self.display, Some(self.selection))?;
        ensure!(Transforms.editing_idle(w), "请先结束拖动或播放");
        ensure!(
            self.ids.len() >= 2 && self.ids[1..].iter().any(|id| *id != self.ids[0]),
            "请至少选择两个对象再建组"
        );
        tree::name(&self.name)?;
        ensure!(self.ids.iter().all(|&id| active(w, id)), "节点已删除");
        let roots = Transforms.branch_roots(w, &self.ids)?;
        ensure!(!roots.is_empty(), "需要选择实体");
        let parent = group_parent(w, &roots)?;
        ensure!(!parent.is_some_and(|p| is_camera(w, p)), "相机是叶节点");
        if let Some(p) = parent {
            let g = w.get::<Node>(p).context("父节点已删除")?.global;
            ensure!(g.is_finite() && g.inverse().is_finite(), "父级不可逆");
        }
        for &id in &roots {
            let n = w.get::<Node>(id).context("节点已删除")?;
            ensure!(
                n.global.is_finite() && n.global.inverse().is_finite(),
                "节点变换不可逆"
            );
        }
        Ok(())
    }

    fn execute(
        self: Box<Self>,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> Result<Outcome> {
        self.validate(api, w)?;
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let selection_before = Trees.selection_snapshot(w);
        let roots = ordered_roots(w, &self.ids)?;
        let parent = group_parent(w, &roots)?;
        let origin = group_origin(w, &roots)?;
        let label = tree::name(&self.name)?;
        let children: Vec<Entity> = {
            let tree = Trees.get(w);
            match parent {
                Some(p) => tree.nodes.get(&p).context("父节点已删除")?.children.clone(),
                None => tree.roots.clone(),
            }
        };
        let removed: HashSet<Entity> = roots
            .iter()
            .copied()
            .filter(|&id| w.get::<Node>(id).is_some_and(|n| n.parent == parent))
            .collect();
        // 有效根已按树序排列：首个相关分支就是第一项通往原父级的孩子。
        let first = {
            let top = top_child(w, roots[0], parent)?;
            children
                .iter()
                .position(|c| *c == top)
                .context("层级已变化")?
        };
        let insert_at = children[..first]
            .iter()
            .filter(|c| !removed.contains(c))
            .count();
        let remaining: Vec<Entity> = children
            .iter()
            .copied()
            .filter(|c| !removed.contains(c))
            .collect();
        let parent_basis = match parent {
            Some(p) => w.get::<Node>(p).context("父节点已删除")?.global,
            None => Mat4::IDENTITY,
        };
        ensure!(
            parent_basis.is_finite() && parent_basis.inverse().is_finite(),
            "父级不可逆"
        );
        // 组的原点在公共父级空间里是纯平移：轴跟随父级，不重置为世界轴。
        let local_origin = Affine3A::from_mat4(parent_basis)
            .inverse()
            .transform_point3(origin);
        let group_local = Mat4::from_translation(local_origin);
        let group_global = parent_basis * group_local;
        ensure!(
            group_global.is_finite() && group_global.inverse().is_finite(),
            "组变换无效"
        );
        let inverse = Affine3A::from_mat4(group_global).inverse();
        let mut moves = Vec::with_capacity(roots.len());
        for &root in &roots {
            let (from_parent, from_local, global) = {
                let n = w.get::<Node>(root).context("节点已删除")?;
                (n.parent, n.local, n.global)
            };
            ensure!(
                global.is_finite() && global.inverse().is_finite(),
                "节点变换不可逆"
            );
            let to_local = Mat4::from(inverse * Affine3A::from_mat4(global));
            ensure!(
                to_local.is_finite() && to_local.inverse().is_finite(),
                "节点变换不可逆"
            );
            ensure!(
                same_world(group_global * to_local, global),
                "建组会改变世界矩阵"
            );
            let basis = modifiers::Rebase::prepare(w, root, parent, group_global, to_local)?;
            moves.push(RootMove {
                id: root,
                from_parent,
                from_local,
                to_parent: None,
                to_local,
                global,
                basis,
            });
        }
        let mut orders: Vec<OrderEdit> = Vec::new();
        for (i, &id) in remaining.iter().enumerate() {
            let after = if i < insert_at { i } else { i + 1 };
            orders.push(OrderEdit {
                id,
                before: w.get::<Sibling>(id).map(|s| s.0),
                after: Some(after as u64),
            });
        }
        for (i, &id) in roots.iter().enumerate() {
            orders.push(OrderEdit {
                id,
                before: w.get::<Sibling>(id).map(|s| s.0),
                after: Some(i as u64),
            });
        }
        let group = w
            .spawn((
                Parked(Node {
                    source_index: usize::MAX,
                    parent,
                    local: group_local,
                    global: group_global,
                }),
                Disabled,
                Label(label),
            ))
            .id();
        orders.push(OrderEdit {
            id: group,
            before: None,
            after: Some(insert_at as u64),
        });
        for m in &mut moves {
            m.to_parent = Some(group);
        }
        let edit = Edit {
            created: Some(Created {
                id: group,
                parent,
                local: group_local,
                global: group_global,
            }),
            moves,
            orders,
            select_created: w.resource::<History>().origin == super::Origin::Human,
            selection: Some(selection_before),
        };
        edit.commit(w, publish)
    }
}

impl Request for Relocate {
    fn validate(&self, _api: &Transforms, w: &World) -> Result<()> {
        frozen(w, self.world, self.tree, self.display, self.selection)?;
        ensure!(Transforms.editing_idle(w), "请先结束拖动或播放");
        ensure!(!self.ids.is_empty(), "需要选择实体");
        ensure!(self.ids.iter().all(|&id| active(w, id)), "节点已删除");
        let roots = Transforms.branch_roots(w, &self.ids)?;
        ensure!(!roots.is_empty(), "需要选择实体");
        let parent = match self.at {
            DropAt::Before(t) | DropAt::After(t) => {
                ensure!(active(w, t), "目标节点已删除");
                ensure!(!descends_from(w, t, &roots)?, "不能移动到自身或子项");
                let parent = w.get::<Node>(t).context("目标节点已删除")?.parent;
                ensure!(!parent.is_some_and(|p| is_camera(w, p)), "相机是叶节点");
                parent
            }
            DropAt::Inside(t) => {
                ensure!(active(w, t), "目标节点已删除");
                ensure!(!is_camera(w, t), "相机是叶节点");
                ensure!(!descends_from(w, t, &roots)?, "不能移动到自身或子项");
                Some(t)
            }
            DropAt::Root => None,
        };
        // 同父纯排序不改局部矩阵，不要求可逆；跨父级才需要父级与节点可逆。
        let mut reparented = false;
        for &id in &roots {
            let n = w.get::<Node>(id).context("节点已删除")?;
            if n.parent == parent {
                continue;
            }
            reparented = true;
            ensure!(
                n.global.is_finite() && n.global.inverse().is_finite(),
                "节点变换不可逆"
            );
        }
        if reparented && let Some(p) = parent {
            let g = w.get::<Node>(p).context("父节点已删除")?.global;
            ensure!(g.is_finite() && g.inverse().is_finite(), "父级不可逆");
        }
        Ok(())
    }

    fn execute(
        self: Box<Self>,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> Result<Outcome> {
        self.validate(api, w)?;
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let roots = ordered_roots(w, &self.ids)?;
        let Some(edit) = plan_relocate(w, &roots, self.at, self.selection.is_some())? else {
            return Ok(Outcome {
                created: None,
                update: (0, false),
            });
        };
        edit.commit(w, publish)
    }
}

/// 计算拖放结果。结果与当前父子及顺序完全相同（no-op）时返回 None。
fn plan_relocate(
    w: &mut World,
    roots: &[Entity],
    at: DropAt,
    follow_selection: bool,
) -> Result<Option<Edit>> {
    let parent = match at {
        DropAt::Before(t) | DropAt::After(t) => w.get::<Node>(t).context("目标节点已删除")?.parent,
        DropAt::Inside(t) => Some(t),
        DropAt::Root => None,
    };
    let children: Vec<Entity> = {
        let tree = Trees.get(w);
        match parent {
            Some(p) => tree.nodes.get(&p).context("父节点已删除")?.children.clone(),
            None => tree.roots.clone(),
        }
    };
    let moved: HashSet<Entity> = roots.iter().copied().collect();
    let remaining: Vec<Entity> = children
        .iter()
        .copied()
        .filter(|c| !moved.contains(c))
        .collect();
    let at_index = match at {
        DropAt::Before(t) => remaining
            .iter()
            .position(|c| *c == t)
            .context("目标已变化")?,
        DropAt::After(t) => {
            remaining
                .iter()
                .position(|c| *c == t)
                .context("目标已变化")?
                + 1
        }
        DropAt::Inside(_) | DropAt::Root => remaining.len(),
    };
    let mut final_children = remaining;
    final_children.splice(at_index..at_index, roots.iter().copied());
    let same_parent = roots
        .iter()
        .all(|&id| w.get::<Node>(id).is_some_and(|n| n.parent == parent));
    if same_parent && final_children == children {
        return Ok(None);
    }
    let reparent = !same_parent;
    let parent_basis = match parent {
        Some(p) if reparent => {
            let g = w.get::<Node>(p).context("父节点已删除")?.global;
            ensure!(g.is_finite() && g.inverse().is_finite(), "父级不可逆");
            g
        }
        _ => Mat4::IDENTITY,
    };
    let inverse = Affine3A::from_mat4(parent_basis).inverse();
    let mut moves = Vec::with_capacity(roots.len());
    for &root in roots {
        let (from_parent, from_local, global) = {
            let n = w.get::<Node>(root).context("节点已删除")?;
            (n.parent, n.local, n.global)
        };
        let (to_local, basis) = if from_parent == parent {
            // 同父只改兄弟顺序：局部矩阵保持原值，也不要求可逆。
            (from_local, modifiers::Rebase::default())
        } else {
            ensure!(
                global.is_finite() && global.inverse().is_finite(),
                "节点变换不可逆"
            );
            let to_local = Mat4::from(inverse * Affine3A::from_mat4(global));
            ensure!(
                to_local.is_finite() && to_local.inverse().is_finite(),
                "节点变换不可逆"
            );
            ensure!(
                same_world(parent_basis * to_local, global),
                "拖放会改变世界矩阵"
            );
            let basis = modifiers::Rebase::prepare(w, root, parent, parent_basis, to_local)?;
            (to_local, basis)
        };
        moves.push(RootMove {
            id: root,
            from_parent,
            from_local,
            to_parent: parent,
            to_local,
            global,
            basis,
        });
    }
    let orders: Vec<OrderEdit> = final_children
        .iter()
        .enumerate()
        .map(|(i, &id)| OrderEdit {
            id,
            before: w.get::<Sibling>(id).map(|s| s.0),
            after: Some(i as u64),
        })
        .collect();
    Ok(Some(Edit {
        created: None,
        moves,
        orders,
        select_created: false,
        selection: follow_selection.then(|| Trees.selection_snapshot(w)),
    }))
}

#[cfg(test)]
#[path = "../../tests/unit/transforms/organize.rs"]
mod tests;
