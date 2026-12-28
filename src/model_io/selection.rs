//! 无窗口操作只接受本次源模型的行号，不能跨进程复用 ECS 句柄。
use super::*;
use bevy_ecs::entity::Entity;
use rayweft_view::{archive::SelectionOrigin, hierarchy::Trees, scene::Document};
use std::collections::HashMap;

// 与实体树相同的兄弟顺序，不受折叠和筛选影响。同名实例也可以独立选中。
fn ordered(doc: &mut Document) -> Vec<Entity> {
    let tree = Trees.get(&mut doc.world);
    let mut stack: Vec<_> = tree.roots.iter().rev().copied().collect();
    let mut ids = Vec::with_capacity(tree.nodes.len());
    while let Some(id) = stack.pop() {
        ids.push(id);
        stack.extend(tree.nodes[&id].children.iter().rev().copied());
    }
    ids
}

pub(super) fn catalog(doc: &mut Document, offset: usize) -> Value {
    let ids = ordered(doc);
    let tree = Trees.get(&mut doc.world);
    let rows: HashMap<_, _> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let items = ids
        .iter()
        .enumerate()
        .skip(offset)
        .take(128)
        .map(|(row, id)| {
            let n = &tree.nodes[id];
            json!({"row":row, "name":n.name.as_ref(), "mesh":n.mesh,
            "parent":n.parent.map(|p|rows[&p]), "children":n.children.len()})
        })
        .collect::<Vec<_>>();
    json!({"offset":offset, "total":ids.len(), "items":items})
}

/// 只抽取指定资产，既不用展开整场光栅数据，也不能回报整场包围盒和三角形数。
pub(super) fn save(
    mut doc: Document,
    target: Target<'_>,
    origin: SelectionOrigin,
    output: &rayweft_output::Target,
) -> Result<Value> {
    let snapshot = match target {
        Target::Nodes(rows) => {
            let ids = ordered(&mut doc);
            let chosen = rows
                .iter()
                .map(|&i| {
                    ids.get(i)
                        .copied()
                        .with_context(|| format!("无效节点行号 {i}"))
                })
                .collect::<Result<Vec<_>>>()?;
            doc.export_selection_at(&chosen, origin)?
        }
        Target::Material(row) => doc.export_snapshot(Some(row))?,
    };
    drop(doc);
    snapshot.publish(output)?;
    let mut report = snapshot.summary();
    match target {
        Target::Nodes(rows) => report["node_rows"] = json!(rows),
        Target::Material(row) => report["material_row"] = json!(row),
    }
    report["path"] = json!(output.path());
    Ok(report)
}

pub(super) enum Target<'a> {
    Nodes(&'a [usize]),
    Material(usize),
}
