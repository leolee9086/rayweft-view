use bevy_ecs::entity::Entity;
use rayweft_view::hierarchy::Forest;
use std::collections::HashSet;
#[derive(Default)]
pub struct Outliner {
    pub window: Option<crate::tool_window::ToolWindow>,
    pub request: Option<bool>,
    pub stamp: Option<(u64, u64)>,
    pub frames: u64,
    pub model: Outline,
}
#[derive(Default)]
pub struct Outline {
    pub selected: Option<Entity>,
    collapsed: HashSet<Entity>,
    positions: std::collections::HashMap<Entity, usize>,
    visible: Vec<(Entity, usize)>,
    dirty: bool,
    scroll: bool,
}
impl Outline {
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }
    fn rebuild(&mut self, t: &Forest) {
        self.positions.clear();
        self.visible.clear();
        let mut stack: Vec<_> = t.roots.iter().rev().map(|&e| (e, 0)).collect();
        while let Some((id, depth)) = stack.pop() {
            self.positions.insert(id, self.visible.len());
            self.visible.push((id, depth));
            if !self.collapsed.contains(&id) {
                stack.extend(t.nodes[&id].children.iter().rev().map(|&e| (e, depth + 1)));
            }
        }
        self.dirty = false;
    }
    pub fn reveal(&mut self, t: &Forest, id: Entity) {
        let mut cursor = t.nodes.get(&id);
        while let Some(n) = cursor {
            cursor = n.parent.and_then(|p| t.nodes.get(&p));
            if let Some(p) = cursor {
                self.dirty |= self.collapsed.remove(&p.id);
            }
        }
        self.selected = Some(id);
        self.scroll = true;
    }
    pub fn show(&mut self, ui: &mut egui::Ui, t: &Forest) -> Option<Entity> {
        let mut clicked = None;
        ui.horizontal(|ui| {
            ui.strong(format!("场景 · {} 个节点", t.nodes.len()));
            if ui.button("全部展开").clicked() {
                self.collapsed.clear();
                self.dirty = true;
            }
            if ui.button("全部折叠").clicked() {
                self.collapsed = t
                    .nodes
                    .values()
                    .filter(|n| !n.children.is_empty())
                    .map(|n| n.id)
                    .collect();
                self.dirty = true;
            }
        });
        ui.separator();
        if self.dirty {
            self.rebuild(t);
        }
        let mut area = egui::ScrollArea::both();
        if self.scroll {
            self.scroll = false;
            if let Some(i) = self
                .selected
                .and_then(|id| self.positions.get(&id).copied())
            {
                area = area.vertical_scroll_offset(
                    (i as f32 * (22. + ui.spacing().item_spacing.y) - ui.available_height() * 0.4)
                        .max(0.),
                );
            }
        }
        area.show_rows(ui, 22., self.visible.len(), |ui, range| {
            for i in range {
                let (id, depth) = self.visible[i];
                let n = &t.nodes[&id];
                ui.push_id(id.to_bits(), |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(22.);
                        ui.add_space(depth as f32 * 16.);
                        if n.children.is_empty() {
                            ui.add_space(22.);
                        } else if ui
                            .add_sized(
                                [22., 20.],
                                egui::Button::new(if self.collapsed.contains(&id) {
                                    "▶"
                                } else {
                                    "▼"
                                })
                                .frame(false),
                            )
                            .clicked()
                        {
                            if !self.collapsed.remove(&id) {
                                self.collapsed.insert(id);
                            }
                            self.dirty = true;
                            ui.ctx().request_repaint();
                        }
                        if ui
                            .selectable_label(self.selected == Some(id), n.name.as_ref())
                            .on_hover_text(format!(
                                "实体 {} · {} 个子节点",
                                id.to_bits(),
                                n.children.len()
                            ))
                            .clicked()
                        {
                            clicked = Some(id);
                        }
                        if n.mesh {
                            ui.weak("网格");
                        } else if !n.children.is_empty() {
                            ui.weak(n.children.len().to_string());
                        }
                    });
                });
            }
        });
        clicked
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::world::World;
    use glam::Mat4;
    use rayweft_view::{hierarchy::Trees, scene::Node};
    #[test]
    #[ignore = "十万节点定位计时"]
    fn large_selection() {
        let mut w = World::new();
        let mut ids = Vec::new();
        for i in 0..100000 {
            ids.push(
                w.spawn(Node {
                    source_index: i,
                    parent: if i == 0 {
                        None
                    } else {
                        Some(ids[(i - 1) / 16])
                    },
                    local: Mat4::IDENTITY,
                    global: Mat4::IDENTITY,
                })
                .id(),
            );
        }
        let start = std::time::Instant::now();
        let t = Trees.get(&mut w);
        let build = start.elapsed();
        let mut o = Outline::default();
        let start = std::time::Instant::now();
        o.rebuild(t);
        let index = start.elapsed();
        assert_eq!(o.visible.len(), ids.len());
        let start = std::time::Instant::now();
        for i in 0..10000 {
            let id = ids[(7919 * i) % ids.len()];
            o.reveal(t, id);
            assert_eq!(o.visible[o.positions[&id]].0, id);
        }
        let elapsed = start.elapsed();
        eprintln!("100k forest={build:?} visible={index:?} reveal_10k={elapsed:?}");
        o.collapsed.insert(ids[0]);
        o.rebuild(t);
        assert_eq!(o.visible.len(), 1);
        o.reveal(t, ids[99999]);
        assert!(o.dirty);
        o.rebuild(t);
        assert!(o.positions.contains_key(&ids[99999]));
    }
}
