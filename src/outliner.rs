use bevy_ecs::entity::Entity;
use rayweft_view::hierarchy::Forest;
use std::collections::HashSet;
#[derive(Default)]
pub struct Outliner {
    pub open: bool,
    pub stamp: Option<(u64, u64)>,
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
    filter: String,
    name: String,
    editing: Option<(Entity, std::sync::Arc<str>)>,
    moving: Option<Entity>,
    confirm: Option<Entity>,
    pub action: Option<crate::transform_panel::Action>,
    pub error: Option<String>,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TreeEdit {
    Create {
        name: String,
        parent: Option<String>,
    },
    Rename {
        entity: String,
        name: String,
    },
    Delete {
        entity: String,
    },
    Reparent {
        entity: String,
        parent: Option<String>,
    },
}
impl TreeEdit {
    pub fn action(self) -> crate::transform_panel::Action {
        use crate::transform_panel::Action;
        match self {
            Self::Create { name, parent } => Action::Group(name, parent),
            Self::Rename { entity, name } => Action::Rename(entity, name),
            Self::Delete { entity } => Action::Delete(entity),
            Self::Reparent { entity, parent } => Action::Reparent(entity, parent),
        }
    }
}

fn handle(id: Entity) -> String {
    id.to_bits().to_string()
}
impl Outline {
    fn toolbar(&mut self, ui: &mut egui::Ui, t: &Forest) {
        use crate::transform_panel::Action;
        let selected = self.selected.filter(|e| t.nodes.contains_key(e));
        // 保存上一次从文档读到的名称。名称框还用作新建组合的草稿，
        // 选择未变时，只替换已提交的值，避免覆盖输入法正在合成的文字。
        let label = selected.map(|e| &t.nodes[&e].name);
        let changed = self.editing.as_ref().map(|(e, _)| *e) != selected;
        if changed {
            self.confirm = None;
        }
        if changed || self.editing.as_ref().map(|(_, n)| n) != label {
            let clean = self
                .editing
                .as_ref()
                .is_some_and(|(_, old)| self.name == old.as_ref());
            if changed || clean || label.is_some_and(|s| self.name.trim() == s.as_ref()) {
                self.name = label.map_or_else(String::new, |s| s.to_string());
            }
            self.editing = selected.zip(label.cloned());
        }
        ui.horizontal(|ui| {
            ui.label("查找");
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("名称或实体编号")
                        .desired_width(175.),
                )
                .changed()
            {
                self.dirty = true;
            }
            if ui.button("清除").clicked() {
                self.filter.clear();
                self.dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("名称");
            ui.add(
                egui::TextEdit::singleline(&mut self.name)
                    .id(egui::Id::new(("tree-name", selected)))
                    .hint_text("输入组合或节点名称")
                    .desired_width(175.),
            );
            if ui
                .add_enabled(selected.is_some(), egui::Button::new("改名"))
                .clicked()
                && let Some(id) = selected
            {
                self.action = Some(Action::Rename(handle(id), self.name.clone()));
            }
        });
        ui.horizontal_wrapped(|ui| {
            let name = if self.name.trim().is_empty()
                || selected.is_some_and(|id| t.nodes[&id].name.as_ref() == self.name)
            {
                "新建组合".to_owned()
            } else {
                self.name.clone()
            };
            if ui.button("新建根组").clicked() {
                self.action = Some(Action::Group(name.clone(), None));
            }
            if let Some(id) = selected {
                if ui.button("添加子组").clicked() {
                    self.action = Some(Action::Group(name, Some(handle(id))));
                }
                if ui.button("移动此项").clicked() {
                    self.moving = Some(id);
                }
                if ui.button("删除…").clicked() {
                    self.confirm = Some(id);
                }
            }
            if ui.button("撤销").clicked() {
                self.action = Some(Action::History(false));
            }
            if ui.button("重做").clicked() {
                self.action = Some(Action::History(true));
            }
        });
        if let Some(id) = self.moving.filter(|id| t.nodes.contains_key(id)) {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("移动「{}」", t.nodes[&id].name));
                if let Some(p) = selected.filter(|p| *p != id)
                    && ui.button("挂到所选节点").clicked()
                {
                    self.action = Some(Action::Reparent(handle(id), Some(handle(p))));
                    self.moving = None;
                }
                if ui.button("移到根层").clicked() {
                    self.action = Some(Action::Reparent(handle(id), None));
                    self.moving = None;
                }
                if ui.button("取消移动").clicked() {
                    self.moving = None;
                }
            });
        }
        if let Some(id) = self.confirm.filter(|id| Some(*id) == selected) {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("删除「{}」及全部子项？", t.nodes[&id].name));
                if ui.button("确认删除").clicked() {
                    self.action = Some(Action::Delete(handle(id)));
                    self.confirm = None;
                }
                if ui.button("保留").clicked() {
                    self.confirm = None;
                }
            });
        }
        if let Some(msg) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, msg);
        }
    }
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }
    fn rebuild(&mut self, t: &Forest) {
        self.positions.clear();
        self.visible.clear();
        if !self.filter.trim().is_empty() {
            self.visible = t
                .search(None, &self.filter)
                .into_iter()
                .enumerate()
                .map(|(i, id)| {
                    self.positions.insert(id, i);
                    (id, 0)
                })
                .collect();
            self.dirty = false;
            return;
        }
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
        self.toolbar(ui, t);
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
        if !self.filter.trim().is_empty() {
            ui.weak(format!("找到 {} 个节点", self.visible.len()));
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
                        if n.children.is_empty() || !self.filter.trim().is_empty() {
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
#[path = "../tests/unit/outliner.rs"]
mod tests;
