//! 模型另存只持有选中分支的创作数据。节点和共用网格的身份是两回事。
use super::{Document, Entity, Export, Geometry, Label, Meshes, Node, Object};
use crate::{
    hierarchy::{Forest, Trees},
    transforms::{Transforms, for_each_root},
};
use anyhow::{Context, Result, ensure};
use std::collections::HashSet;

/// 由叶向根剔除不含网格的分支，避免夹带兄弟对象、空设施和机位。
/// 每个保留节点只走一次；重叠的父子勾选已经和多选变换共用去重。
fn branches(
    tree: &Forest,
    mut roots: Vec<Entity>,
    selected: &[Entity],
) -> Result<Vec<(Entity, Option<usize>)>> {
    roots.sort_unstable_by_key(|id| id.index());
    let mut pending = roots
        .into_iter()
        .rev()
        .map(|id| (id, None))
        .collect::<Vec<_>>();
    let mut order = Vec::new();
    let mut keep = Vec::new();
    while let Some((id, parent)) = pending.pop() {
        let branch = tree.nodes.get(&id).context("选中节点已移除")?;
        let slot = order.len();
        order.push((id, parent));
        keep.push(branch.mesh);
        pending.extend(
            branch
                .children
                .iter()
                .rev()
                .map(|&child| (child, Some(slot))),
        );
    }
    for i in (0..order.len()).rev() {
        if !keep[i] {
            continue;
        }
        if let Some(parent) = order[i].1 {
            keep[parent] = true;
        }
    }
    // 父子一起勾选时，空子项也可能已被去重。只剪掉隐含的空分支，
    // 明确点名的目标若无网格，不能把其余部分报成全部成功。
    if keep.contains(&false) {
        let explicit: HashSet<_> = selected.iter().copied().collect();
        for ((id, _), &used) in order.iter().zip(&keep) {
            ensure!(
                used || !explicit.contains(id),
                "「{}」没有网格，请只选择模型或包含模型的组合",
                tree.nodes[id].name
            );
        }
    }
    let mut compact = Vec::new();
    let mut indices = vec![0; order.len()];
    for (i, (id, parent)) in order.into_iter().enumerate() {
        if keep[i] {
            indices[i] = compact.len();
            compact.push((id, parent.map(|p| indices[p])));
        }
    }
    Ok(compact)
}

impl Document {
    /// 冻结完整网格，不把当前镜头、裁剪名单或动画预览带进独立资产。
    pub fn export_selection(&mut self, ids: &[Entity]) -> Result<Export> {
        let world = &mut self.world;
        ensure!(
            Transforms.editing_idle(world),
            "请先结束拖动或停止播放，再另存选区"
        );
        let mut roots = Vec::new();
        for_each_root(world, ids, |id, _| {
            roots.push(id);
            Ok(())
        })?;
        let order = branches(Trees.get(world), roots, ids)?;
        let mut meshes = Meshes::default();
        let mut nodes = Vec::with_capacity(order.len());
        for (id, parent) in order {
            let node = world.get::<Node>(id).context("选中节点已移除")?;
            // 选区外的祖先不写入；只在断开处使用世界矩阵，保留剪切和镜像。
            let pose = if parent.is_none() {
                node.global
            } else {
                node.local
            };
            nodes.push(Object {
                name: world
                    .get::<Label>(id)
                    .map(|v| v.0.to_string())
                    .unwrap_or_default(),
                parent,
                matrix: pose.to_cols_array(),
                mesh: world.get::<Geometry>(id).map(|g| meshes.intern(g)),
            });
        }
        let used = meshes
            .items
            .iter()
            .flat_map(|g| g.0.iter())
            .map(|p| p.material.unwrap_or(usize::MAX))
            .collect::<HashSet<_>>();
        let contents = self.export_contents(None, Some(&used))?;
        ensure!(contents.items.len() == used.len(), "选中模型缺少绑定的材质");
        let mut out = Export::new(contents);
        out.nodes = nodes;
        out.meshes = meshes.items;
        Ok(out)
    }
}
