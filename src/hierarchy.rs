//! 文档级层级快照。结构变化才重建，位姿和折叠状态不进入快照。
use crate::{
    native::Label,
    scene::{Geometry, Node},
    transforms::HierarchyRevision,
};
use bevy_ecs::prelude::*;
use cordis::{Context, Plugin, Service};
use std::{collections::HashMap, sync::Arc};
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
#[derive(Resource, Default)]
pub struct Forest {
    pub revision: u64,
    pub roots: Vec<Entity>,
    pub nodes: HashMap<Entity, Branch>,
}
/// 主选择属于文档，不依赖某个面板的生命周期或排序。
#[derive(Resource)]
struct Active(Entity);
impl Trees {
    pub fn selected(&self, w: &World) -> Option<Entity> {
        let id = w.get_resource::<Active>()?.0;
        w.get::<Node>(id).map(|_| id)
    }
    pub fn select(&self, w: &mut World, id: Entity) -> anyhow::Result<()> {
        anyhow::ensure!(w.get::<Node>(id).is_some(), "实体已移除");
        w.insert_resource(Active(id));
        Ok(())
    }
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
            for (id, n, label, mesh) in w
                .query::<(Entity, &Node, Option<&Label>, Has<Geometry>)>()
                .iter(w)
            {
                order.push((n.source_index, id, n.parent));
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
            order.sort_unstable_by_key(|&(n, e, _)| (n, e.index()));
            for (_, id, parent) in order {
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
mod tests {
    use super::*;
    use glam::Mat4;
    #[test]
    fn tree_reparent_undo() -> anyhow::Result<()> {
        let mut w = World::new();
        let node = |parent| Node {
            source_index: 0,
            parent,
            local: Mat4::IDENTITY,
            global: Mat4::IDENTITY,
        };
        let p = w.spawn(node(None)).id();
        let c = w.spawn(node(Some(p))).id();
        let a = crate::transforms::Transforms;
        assert_eq!(Trees.get(&mut w).nodes[&p].children, [c]);
        a.reparent(&mut w, c, None)?;
        assert_eq!(Trees.get(&mut w).roots.len(), 2);
        a.undo(&mut w)?;
        assert_eq!(Trees.get(&mut w).roots, [p]);
        Ok(())
    }
}
