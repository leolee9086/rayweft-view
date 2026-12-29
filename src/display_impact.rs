//! 重挂预检：只读各状态的稀疏规则，不切换活动机位，不为非活动状态建立整场掩码。
use crate::{
    display::{Rule, State, Table},
    hierarchy::Forest,
    scene::Node,
};
use bevy_ecs::{entity::Entity, world::World};

/// 计数覆盖整个受影响分支，名单只供界面预览，不随分支大小分配。
#[derive(Default)]
pub struct Impact {
    pub id: u64,
    pub name: String,
    pub shown: usize,
    pub hidden: usize,
    pub examples: Vec<(Entity, bool)>,
}

impl Impact {
    pub fn summary(&self) -> String {
        format!(
            "「{}」：{} 项将隐藏，{} 项将显示",
            self.name, self.hidden, self.shown
        )
    }
}

/// 仅检查父链；无论后代有没有显式显示，都不能越过隐藏祖先。
fn visible(w: &World, state: &State, mut parent: Option<Entity>) -> bool {
    let mut left = w.entities().len();
    while let Some(id) = parent {
        if left == 0 || state.rules.get(&id) == Some(&Rule::Hide) {
            return false;
        }
        left -= 1;
        parent = w.get::<Node>(id).and_then(|n| n.parent);
    }
    true
}

/// `roots` 是已归并、互不嵌套的有效根；新组没有覆盖，等价于挂到新组的父级。
pub fn changes(
    w: &World,
    forest: &Forest,
    roots: &[Entity],
    parent: Option<Entity>,
) -> Vec<Impact> {
    let Some(table) = w.get_resource::<Table>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for state in &table.states {
        if state.rules.is_empty() {
            continue;
        }
        let after = visible(w, state, parent);
        let mut change = Impact::default();
        for &root in roots {
            let Some(node) = w.get::<Node>(root) else {
                continue;
            };
            // 父级有效结果相同，整枝都不变。同父排序不用看任何子节点。
            if node.parent == parent || visible(w, state, node.parent) == after {
                continue;
            }
            stack.push(root);
            while let Some(id) = stack.pop() {
                if state.rules.get(&id) == Some(&Rule::Hide) {
                    continue;
                }
                let Some(branch) = forest.nodes.get(&id) else {
                    continue;
                };
                if after {
                    change.shown += 1;
                } else {
                    change.hidden += 1;
                }
                if change.examples.len() < 8 {
                    change.examples.push((id, after));
                }
                stack.extend(branch.children.iter().rev().copied());
            }
        }
        if !change.examples.is_empty() {
            change.id = state.id;
            change.name.clone_from(&state.name);
            out.push(change);
        }
    }
    out
}
