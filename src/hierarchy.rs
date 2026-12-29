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
use std::{collections::HashMap, sync::Arc};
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
    // 每版森林建好后只排一次。未从根到达的异常节点没有位次。
    position: usize,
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

    /// 前序位置。结构无环时每个节点只出现一次；不在树中的实体返回 None。
    pub fn rank(&self, id: Entity) -> Option<usize> {
        let position = self.nodes.get(&id)?.position;
        (position != usize::MAX).then_some(position)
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
                        position: usize::MAX,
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
            // 迭代而非递归；不要在大选区里为每个成员从根开始查找。
            let mut stack: Vec<_> = tree.roots.iter().rev().copied().collect();
            let mut position = 0;
            while let Some(id) = stack.pop() {
                let branch = tree.nodes.get_mut(&id).expect("刚构建的树节点");
                branch.position = position;
                position += 1;
                stack.extend(branch.children.iter().rev().copied());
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
