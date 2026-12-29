//! 文档级层级快照。结构变化才重建，位姿和折叠状态不进入快照。
use crate::{
    native::Label,
    scene::{Geometry, Node},
    transforms::HierarchyRevision,
};
use bevy_ecs::prelude::*;
use cordis::{Context, Plugin, Service};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
};
/// 选择模式。直接模式保持原有任意多选；层次模式把视口命中提升到当前范围内的直接孩子。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SelectionMode {
    /// 视口命中即原节点，任意层级可多选。
    #[default]
    Direct,
    /// 进入组合后只选当前范围的直接孩子，多选只限同级。
    Hierarchical,
}
pub struct TreePlugin;
pub struct Trees;
impl Service for Trees {
    const NAME: &'static str = "rayweft/scene/hierarchy";
}
impl Plugin for TreePlugin {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let _s = ctx
            .provide(Arc::new(Trees))
            .map_err(std::io::Error::other)?;
        Ok(())
    }
}
pub struct Branch {
    pub id: Entity,
    pub parent: Option<Entity>,
    pub name: Arc<str>,
    pub mesh: bool,
    pub children: Vec<Entity>,
}

/// 一次组织事务写回的改动：换过父级的节点及其新父级、兄弟次序被改写过的节点、
/// 其中仍有显式次序者的新值，以及新建或停放的组。
#[derive(Clone, Copy)]
pub(crate) struct Reorganized<'a> {
    pub(crate) revision: u64,
    pub(crate) added: Option<Entity>,
    pub(crate) removed: Option<Entity>,
    pub(crate) moves: &'a [(Entity, Option<Entity>)],
    pub(crate) ordered: &'a [Entity],
    pub(crate) ranks: &'a HashMap<Entity, u64>,
}
/// 同父子项的显式先后，与导入顺序 `source_index` 相互独立。值小的在前；
/// 没有该组件的节点排在有显式值的兄弟之后，按导入顺序（`source_index`、实体序号）。
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sibling(pub(crate) u64);
#[derive(Resource, Default)]
pub struct Forest {
    pub revision: u64,
    pub roots: Vec<Entity>,
    pub nodes: HashMap<Entity, Branch>,
    /// 只在需要精确序号时构造；结构变更整份失效，普通读取不用付出遍历成本。
    positions: OnceLock<HashMap<Entity, usize>>,
}
impl Forest {
    /// 树显示顺序的前序迭代；实体树、归档与粘贴共用同一份子项顺序。
    pub fn preorder(&self) -> impl Iterator<Item = Entity> + '_ {
        let mut todo: Vec<Entity> = self.roots.iter().rev().copied().collect();
        std::iter::from_fn(move || {
            let id = todo.pop()?;
            todo.extend(self.nodes[&id].children.iter().rev().copied());
            Some(id)
        })
    }

    /// 只有调用者需要精确序号或大批量排序时才遍历全树。首次展示和局部重挂后读树都不编号。
    pub fn rank(&self, id: Entity) -> Option<usize> {
        self.positions
            .get_or_init(|| self.preorder().enumerate().map(|(i, id)| (id, i)).collect())
            .get(&id)
            .copied()
    }

    /// 小选区只比较根到目标沿途的兄弟键，字典序即前序；不会因为拖走一个节点就访问十万兄弟。
    /// 限制整批累计路径长度，深树共享长父链时改用一次线性遍历，不按每个目标复制整条长链。
    fn sort_sparse(&self, w: &World, ids: &mut [Entity]) -> Option<()> {
        let mut budget = (self.nodes.len() / 4).clamp(64, 8192);
        if self.positions.get().is_some() || ids.len() > budget {
            return None;
        }
        let mut keyed = Vec::with_capacity(ids.len());
        for &id in ids.iter() {
            let mut cursor = Some(id);
            let mut path = Vec::new();
            while let Some(key) = cursor {
                budget = budget.checked_sub(1)?;
                let node = self.nodes.get(&key)?;
                path.push(sibling_key(w, key));
                cursor = node.parent;
            }
            path.reverse();
            keyed.push((path, id));
        }
        keyed.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (slot, (_, id)) in ids.iter_mut().zip(keyed) {
            *slot = id;
        }
        Some(())
    }

    /// 不可达的异常节点没有前序位次，整批拒绝，不留下部分排序的结果。
    pub(crate) fn sort_roots(&self, w: &World, ids: &mut [Entity]) -> bool {
        if self.sort_sparse(w, ids).is_some() {
            return true;
        }
        if !ids.iter().all(|&id| self.rank(id).is_some()) {
            return false;
        }
        ids.sort_by_cached_key(|&id| self.rank(id));
        true
    }

    /// 深度优先，保留显示顺序。只在搜索词或树版本变化后重建匹配列表。
    pub fn search(&self, parent: Option<Entity>, text: &str) -> Vec<Entity> {
        let key = text.trim().to_lowercase();
        let roots = parent
            .and_then(|p| self.nodes.get(&p))
            .map_or(&self.roots, |p| &p.children);
        let mut stack = roots.iter().rev().copied().collect::<Vec<_>>();
        let mut matches = Vec::new();
        while let Some(id) = stack.pop() {
            let node = &self.nodes[&id];
            if node.name.to_lowercase().contains(&key) || id.to_bits().to_string() == key {
                matches.push(id);
            }
            stack.extend(node.children.iter().rev().copied());
        }
        matches
    }

    /// 组织事务已核对并写入父边、兄弟顺序和新建组的停放后，就地同步缓存的森林，
    /// 免得一次局部改动让下一次读取重建整棵树。只在缓存正好对应事务开始前的层级版本时调用；
    /// 兄弟排序键与全量重建相同，精确的前序位次按需计算。
    pub(crate) fn reorganize(&mut self, w: &World, edit: &Reorganized<'_>) {
        let Reorganized {
            revision,
            added,
            removed,
            moves,
            ordered,
            ranks,
        } = *edit;
        // 换过父级的节点（含新建组）：先从原父级摘除，再按排序键并入新父级。
        let mut entered: HashSet<Entity> = HashSet::new();
        let mut entering: Vec<(Entity, Option<Entity>)> = Vec::new();
        if let Some(id) = added {
            let node = w.get::<Node>(id).expect("新建组已激活");
            let name = w
                .get::<Label>(id)
                .map(|l| l.0.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("节点 {}", node.source_index).into());
            self.nodes.insert(
                id,
                Branch {
                    id,
                    parent: node.parent,
                    name,
                    mesh: w.get::<Geometry>(id).is_some(),
                    children: Vec::new(),
                },
            );
            // 新组自身也要进入父级的子项列表；下面的 moves 只有挂入新组的孩子。
            entering.push((id, node.parent));
            entered.insert(id);
        }
        let mut leaving: HashMap<Option<Entity>, Vec<Entity>> = HashMap::new();
        for &(id, parent) in moves {
            let Some(branch) = self.nodes.get(&id) else {
                continue;
            };
            if branch.parent == parent {
                continue;
            }
            leaving.entry(branch.parent).or_default().push(id);
            entering.push((id, parent));
            entered.insert(id);
        }
        for (&parent, ids) in &mut leaving {
            // 子项动辄十万：有序二分比逐个哈希查找便宜。
            ids.sort_unstable();
            let list = self.children_mut(parent);
            list.retain(|c| ids.binary_search(c).is_err());
        }
        // 撤销时先摘掉已停放的新组，不能让失去排序键的占位项参与二分插入。
        if let Some(id) = removed {
            let parent = self.nodes.remove(&id).and_then(|branch| branch.parent);
            self.children_mut(parent).retain(|c| *c != id);
        }
        for (id, parent) in entering {
            if let Some(branch) = self.nodes.get_mut(&id) {
                branch.parent = parent;
            }
            let list = self.children_mut(parent);
            let at = list.partition_point(|&c| sibling_key(w, c) < sibling_key(w, id));
            list.insert(at, id);
        }
        // 原本就在同一父级、只改了次序的：整份子项按新次序重排。
        // 次序齐全时按名次直接落位；否则回退到与全量重建相同的排序键。
        let mut sorted: HashSet<Option<Entity>> = HashSet::new();
        for &id in ordered {
            if entered.contains(&id) {
                continue;
            }
            if let Some(parent) = self.nodes.get(&id).map(|b| b.parent) {
                sorted.insert(parent);
            }
        }
        for parent in sorted {
            let list = self.children_mut(parent);
            let n = list.len();
            let mut slots: Vec<Option<Entity>> = vec![None; n];
            for &id in list.iter() {
                if let Some(&rank) = ranks.get(&id)
                    && let Some(slot) = slots.get_mut(rank as usize)
                    && slot.is_none()
                {
                    *slot = Some(id);
                }
            }
            if slots.iter().all(Option::is_some) {
                *list = slots.into_iter().flatten().collect();
            } else {
                let mut keyed: Vec<((bool, u64, usize, bevy_ecs::entity::EntityIndex), Entity)> =
                    list.iter().map(|&id| (sibling_key(w, id), id)).collect();
                keyed.sort_unstable_by_key(|&(key, _)| key);
                *list = keyed.into_iter().map(|(_, id)| id).collect();
            }
        }
        self.revision = revision;
        self.positions.take();
    }

    /// 父级的子项列表；根层用 `None`。父级不在树中时同样落到根层，与全量重建一致。
    fn children_mut(&mut self, parent: Option<Entity>) -> &mut Vec<Entity> {
        match parent.and_then(|p| self.nodes.get_mut(&p)) {
            Some(branch) => &mut branch.children,
            None => &mut self.roots,
        }
    }
}

/// 与全量重建相同的兄弟排序键：有显式次序的在前，其后按导入顺序与实体序号。
fn sibling_key(w: &World, id: Entity) -> (bool, u64, usize, bevy_ecs::entity::EntityIndex) {
    let rank = w.get::<Sibling>(id).map(|s| s.0);
    let source = w.get::<Node>(id).map_or(usize::MAX, |n| n.source_index);
    (rank.is_none(), rank.unwrap_or(0), source, id.index())
}

mod scope;
mod selection;
pub use selection::Marks;
pub(crate) use selection::SelectionSnapshot;

impl Trees {
    pub fn revision(&self, w: &World) -> u64 {
        w.get_resource::<HierarchyRevision>().map_or(0, |r| r.0)
    }
    pub fn get<'a>(&self, w: &'a mut World) -> &'a Forest {
        w.init_resource::<HierarchyRevision>();
        let revision = self.revision(w);
        if w.get_resource::<Forest>()
            .is_none_or(|t| t.revision != revision)
        {
            let mut tree = Forest {
                revision,
                ..Default::default()
            };
            let mut order = Vec::new();
            for (id, n, label, mesh, sibling) in w
                .query::<(
                    Entity,
                    &Node,
                    Option<&Label>,
                    Has<Geometry>,
                    Option<&Sibling>,
                )>()
                .iter(w)
            {
                order.push((sibling.map(|s| s.0), n.source_index, id, n.parent));
                let name = label
                    .map(|l| l.0.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("节点 {}", n.source_index).into());
                tree.nodes.insert(
                    id,
                    Branch {
                        id,
                        parent: n.parent,
                        name,
                        mesh,
                        children: vec![],
                    },
                );
            }
            // 有显式排序值的兄弟在前，按其值；其余保持导入顺序。
            order.sort_unstable_by_key(|&(rank, n, e, _)| {
                (rank.is_none(), rank.unwrap_or(0), n, e.index())
            });
            for (_, _, id, parent) in order {
                if let Some(p) = parent.and_then(|p| tree.nodes.get_mut(&p)) {
                    p.children.push(id);
                } else {
                    tree.roots.push(id);
                }
            }
            w.insert_resource(tree);
        }
        w.resource::<Forest>()
    }
}

#[cfg(test)]
#[path = "../tests/unit/hierarchy.rs"]
mod tests;

#[cfg(test)]
#[path = "../tests/unit/scope.rs"]
mod scope_tests;
