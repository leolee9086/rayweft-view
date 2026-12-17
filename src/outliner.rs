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
    visible: Vec<(Entity, usize)>,
    dirty: bool,
    scroll: bool,
}
impl Outline {
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }
    fn rebuild(&mut self, t: &Forest) {
        self.visible.clear();
        let mut stack: Vec<_> = t.roots.iter().rev().map(|&e| (e, 0)).collect();
        while let Some((id, depth)) = stack.pop() {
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
                .visible
                .iter()
                .position(|(id, _)| Some(*id) == self.selected)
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
