//! 增量刷新的边界是规则改变的有效根，不是所有已有隐藏项。
//! 父节点只记录有隐藏内容的直属子枝数，最后一枝恢复时才需继续向上通知。
use super::*;

impl Mask {
    fn covered(&self, id: Entity) -> bool {
        self.hidden.contains(&id) || self.partial.contains_key(&id)
    }

    /// 在子枝的「含隐藏内容」发生变化时向上汇总；兄弟无需重新扫描。
    pub(super) fn propagate(&mut self, w: &World, mut child: Entity, add: bool) {
        while let Some(parent) = w.get::<Node>(child).and_then(|n| n.parent) {
            if self.hidden.contains(&parent) {
                break;
            }
            if add {
                let count = self.partial.entry(parent).or_default();
                *count += 1;
                if *count > 1 {
                    break;
                }
            } else {
                let Some(count) = self.partial.get_mut(&parent) else {
                    break;
                };
                *count -= 1;
                if *count > 0 {
                    break;
                }
                self.partial.remove(&parent);
            }
            child = parent;
        }
    }
}

/// 仅同步命中旧版本的缓存。冷启动、换档、改树时交由 mask_for 做完整求值。
/// 旧快照仍可能被摄影任务持有，只有实际显隐改变才写时复制隐藏集。
pub(super) fn refresh(w: &World, previous: &TableSnapshot, roots: &[Entity]) {
    let (Some(cache), Some(table)) = (w.get_resource::<Cache>(), w.get_resource::<Table>()) else {
        return;
    };
    let state = table.current_state();
    let Some(old) = previous.states.iter().find(|s| s.id == state.id) else {
        return;
    };
    let mut entries = lock(cache);
    let Some(slot) = entries.get_mut(&state.id) else {
        return;
    };
    if slot.topo != topo(w) || slot.revision != old.revision {
        return;
    }
    if roots.is_empty() {
        // 显式显示与继承等效，不必复制掩码。
        slot.revision = state.revision;
        return;
    }
    let forest = w
        .get_resource::<crate::hierarchy::Forest>()
        .filter(|t| t.revision == slot.topo);
    let own = forest.is_none().then(|| children_map(w));
    let mask = Arc::make_mut(&mut slot.mask);
    let mut stack = Vec::new();
    for &root in roots {
        let Some(node) = w.get::<Node>(root) else {
            continue;
        };
        let inherited = node.parent.and_then(|p| mask.blocked.get(&p).copied());
        let before = mask.covered(root);
        // 入栈时传播最近的隐藏来源，出栈时汇总可见父节点的半亮状态。
        stack.push((root, inherited, false));
        while let Some((id, ancestor, done)) = stack.pop() {
            if done {
                if ancestor.is_none()
                    && id != root
                    && mask.covered(id)
                    && let Some(parent) = w.get::<Node>(id).and_then(|n| n.parent)
                {
                    *mask.partial.entry(parent).or_default() += 1;
                }
                continue;
            }
            let blocker = if state.rules.get(&id) == Some(&Rule::Hide) {
                Some(id)
            } else {
                ancestor
            };
            mask.partial.remove(&id);
            if let Some(by) = blocker {
                if mask.blocked.insert(id, by).is_none() {
                    Arc::make_mut(&mut mask.hidden).insert(id);
                }
            } else if mask.blocked.remove(&id).is_some() {
                Arc::make_mut(&mut mask.hidden).remove(&id);
            }
            stack.push((id, ancestor, true));
            stack.extend(
                kids(forest, own.as_deref(), id)
                    .iter()
                    .map(|&kid| (kid, blocker, false)),
            );
        }
        let after = mask.covered(root);
        if before != after {
            mask.propagate(w, root, after);
        }
    }
    slot.revision = state.revision;
}
