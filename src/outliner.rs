use crate::transform_panel::{Action, Editor, Marks};
use bevy_ecs::entity::Entity;
use bevy_ecs::world::World;
use rayweft_view::hierarchy::Forest;
use rayweft_view::{clipping::Filter, transforms::clips::clip};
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
    anchor: Option<Entity>,
    pub marks: Option<Marks>,
    #[cfg(windows)]
    pub save_selection: bool,
    #[cfg(windows)]
    pub save_row: Option<Entity>,
    positions: std::collections::HashMap<Entity, usize>,
    visible: Vec<(Entity, usize)>,
    dirty: bool,
    scroll: bool,
    filter: String,
    name: String,
    editing: Option<(Entity, std::sync::Arc<str>)>,
    moving: Option<Entity>,
    confirm: Option<Entity>,
    pub action: Option<Action>,
    pub error: Option<String>,
    #[cfg(windows)]
    pub save_status: rayweft_ui::SaveFeedback,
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
    pub fn action(self) -> Action {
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
// 机位挑选的是框，下面显示的是框的模型名单。未点名模型时仍须区分两种相反的范围。
fn badge(w: &World, id: Entity, filter: Option<&Filter>) -> Option<(&'static str, egui::Color32)> {
    use egui::Color32;
    if w.get::<rayweft_view::camera::Bookmark>(id).is_some() {
        return Some(("已记相机", Color32::LIGHT_BLUE));
    }
    if let Some(c) = clip(w, id) {
        let f = &c.filter;
        let unbound = f.exclude.is_empty() && f.include.as_ref().is_none_or(HashSet::is_empty);
        let in_view = w
            .get_resource::<rayweft_view::camera::ViewState>()
            .is_none_or(|views| views.current_clips().includes(id));
        let label = match (unbound, c.enabled, in_view) {
            (true, false, _) => "未绑定·停用",
            (true, _, false) => "未绑定·机位未用",
            (true, _, _) if f.include.is_none() => "未绑定·全裁",
            (true, _, _) => "未绑定·不裁",
            (false, false, _) => "已停用",
            (false, _, false) => "机位未用",
            _ => "裁剪框",
        };
        return Some((
            label,
            if unbound {
                Color32::LIGHT_RED
            } else {
                Color32::LIGHT_BLUE
            },
        ));
    }
    let f = filter?;
    if f.exclude.contains(&id) {
        Some(("排除", Color32::from_rgb(255, 124, 201)))
    } else if f.include.as_ref().is_some_and(|s| s.contains(&id)) {
        Some(("包含", Color32::from_rgb(82, 226, 154)))
    } else {
        None
    }
}

// 先给右侧状态留位置，再省略过长的名称。折叠按钮与名称的点击区域分离，
// 徽标留在行内，选中灯具时也能看清实际驱动视口的相机。
fn node_row(
    ui: &mut egui::Ui,
    node: &rayweft_view::hierarchy::Branch,
    current: bool,
    selected: bool,
    height: f32,
    badge: Option<(&str, egui::Color32)>,
    checkbox: bool,
) -> egui::Response {
    let space = if checkbox {
        ui.spacing().interact_size.x.max(ui.spacing().icon_width) + ui.spacing().item_spacing.x
    } else {
        0.
    };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2((ui.available_width() - space).max(1.), height),
        egui::Sense::click(),
    );
    let v = ui.visuals();
    let mut name = rect.shrink2(egui::vec2(9., 0.));
    if selected || response.hovered() || response.has_focus() {
        let fill = if selected {
            v.selection.bg_fill
        } else {
            v.widgets.inactive.weak_bg_fill
        };
        ui.painter().rect_filled(rect, 6., fill);
    }
    if current {
        let badge = egui::Rect::from_center_size(
            name.right_center() - egui::vec2(38., 0.),
            egui::vec2(76., 25.),
        );
        ui.painter().rect_filled(badge, 6., v.hyperlink_color);
        ui.painter().text(
            badge.center(),
            egui::Align2::CENTER_CENTER,
            "当前相机",
            egui::TextStyle::Small.resolve(ui.style()),
            v.extreme_bg_color,
        );
        name.max.x = badge.left() - 8.;
    } else if let Some((label, color)) = badge {
        let tag = ui.painter().text(
            name.right_center(),
            egui::Align2::RIGHT_CENTER,
            label,
            egui::TextStyle::Small.resolve(ui.style()),
            color,
        );
        name.max.x = tag.left() - 8.;
    } else if node.mesh || !node.children.is_empty() {
        let hint = if node.mesh {
            "网格".to_owned()
        } else {
            format!("{} 项", node.children.len())
        };
        let color = if selected {
            v.selection.stroke.color
        } else {
            v.weak_text_color()
        };
        let tag = ui.painter().text(
            name.right_center(),
            egui::Align2::RIGHT_CENTER,
            hint,
            egui::TextStyle::Small.resolve(ui.style()),
            color,
        );
        name.max.x = tag.left() - 8.;
    }
    let mut text = egui::RichText::new(node.name.as_ref());
    if let Some((_, color)) = badge
        && color == egui::Color32::LIGHT_RED
    {
        text = text.color(color);
    }
    let title = ui
        .new_child(
            egui::UiBuilder::new()
                .max_rect(name)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        )
        .add(
            egui::Label::new(text)
                .selectable(false)
                .truncate()
                .show_tooltip_when_elided(false),
        );
    response.labelled_by(title.id).on_hover_text(format!(
        "{}\n实体 {} · {} 个子节点",
        node.name,
        node.id.to_bits(),
        node.children.len()
    ))
}

impl Outline {
    fn toolbar(&mut self, ui: &mut egui::Ui, w: &World, editor: Option<&Editor>) {
        use rayweft_view::transforms::{
            clip_edit::{fit_bound, fit_branch},
            operation::Target,
        };
        let t = w.resource::<Forest>();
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
        let action_width = 58.;
        ui.horizontal(|ui| {
            ui.label("查找");
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("名称或实体编号")
                        .margin(egui::Margin::symmetric(8, 6))
                        .desired_width(
                            ui.available_width() - action_width - ui.spacing().item_spacing.x,
                        ),
                )
                .changed()
            {
                self.dirty = true;
            }
            if ui
                .add_enabled(
                    !self.filter.is_empty(),
                    egui::Button::new("清除").min_size(egui::vec2(action_width, 0.)),
                )
                .clicked()
            {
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
                    .margin(egui::Margin::symmetric(8, 6))
                    .desired_width(
                        ui.available_width() - action_width - ui.spacing().item_spacing.x,
                    ),
            );
            if ui
                .add_enabled(
                    selected.is_some(),
                    egui::Button::new("改名").min_size(egui::vec2(action_width, 0.)),
                )
                .clicked()
                && let Some(id) = selected
            {
                self.action = Some(Action::Rename(handle(id), self.name.clone()));
            }
        });
        ui.horizontal_wrapped(|ui| {
            // 保留完整的操作文字和行高，窄窗优先收紧横向留白。
            if ui.available_width() < 300. {
                ui.spacing_mut().button_padding.x = 5.;
            }
            let custom = !self.name.trim().is_empty()
                && selected.is_none_or(|id| t.nodes[&id].name.as_ref() != self.name);
            let draft = |fallback: &str| {
                if custom {
                    self.name.clone()
                } else {
                    fallback.to_owned()
                }
            };
            let name = draft("新建组合");
            if ui.button("新建根组").clicked() {
                self.action = Some(Action::Group(name.clone(), None));
            }
            if ui
                .button("新建裁剪框")
                .on_hover_text("按当前场景范围创建独立框，在属性中调整六面和实例过滤")
                .clicked()
            {
                let op = rayweft_view::transforms::clip_edit::fit_scene(draft("裁剪框"));
                self.action = Some(Action::Operation(op));
            }
            let branch = selected.filter(|id| t.nodes[id].mesh || !t.nodes[id].children.is_empty());
            if let Some(id) = branch
                && ui
                    .button("按选中建框")
                    .on_hover_text("取当前节点和子模型的世界范围，过滤对象另选")
                    .clicked()
            {
                self.action = Some(Action::Operation(fit_branch(
                    draft("裁剪框"),
                    Target::Local(w.id(), id),
                    Default::default(),
                    None,
                )));
            }
            let checked = editor.filter(|e| e.checked_count() != 0);
            if (branch.is_some() || checked.is_some())
                && ui
                    .button("按选中建框并绑定")
                    .on_hover_text(
                        "有候选时按候选，否则按当前节点。用这些分支的网格取范围，并只裁这些实例。",
                    )
                    .clicked()
            {
                let targets = match checked {
                    Some(e) => e.checked_handles().cloned().map(Target::Handle).collect(),
                    None => branch
                        .into_iter()
                        .map(|id| Target::Local(w.id(), id))
                        .collect(),
                };
                self.action = Some(Action::Operation(fit_bound(draft("裁剪框"), targets)));
            }
            if let Some(id) = selected {
                if ui.button("添加子组").clicked() {
                    self.action = Some(Action::Group(name, Some(handle(id))));
                }
                if ui.button("移动").clicked() {
                    self.moving = Some(id);
                }
                if ui
                    .button(egui::RichText::new("删除…").color(ui.visuals().error_fg_color))
                    .clicked()
                {
                    self.confirm = Some(id);
                }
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
        #[cfg(windows)]
        self.save_status.show(ui);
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
        self.anchor = Some(id);
        self.selected = Some(id);
        self.scroll = true;
    }
    fn mark_rows(&mut self, i: usize, extend: bool, filtering: bool) -> Marks {
        let id = self.visible[i].0;
        // 锚点保存实体而非行号，折叠或搜索隐藏锚点后从当前行重新开始。
        if extend && let Some(&a) = self.anchor.as_ref().and_then(|e| self.positions.get(e)) {
            let ids = self.visible[a.min(i)..=a.max(i)]
                .iter()
                .map(|r| r.0)
                .filter(|&e| !filtering || Some(e) != self.selected)
                .collect();
            return Marks::Extend(ids);
        }
        self.anchor = Some(id);
        Marks::Toggle(id)
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        w: &mut World,
        camera: Option<Entity>,
        editor: Option<&Editor>,
    ) -> Option<Entity> {
        rayweft_view::hierarchy::Trees.get(w);
        let w: &World = w;
        let t = w.resource::<Forest>();
        let trees = rayweft_view::hierarchy::Trees;
        self.selected = trees.selected(w);
        let filtering = trees.editing_filter(w);
        let filter = self
            .selected
            .and_then(|id| clip(w, id))
            .map(|c| c.filter.as_ref());
        if editor.is_none_or(|editor| editor.checked_count() == 0) {
            self.anchor = None;
        } else if self.anchor.is_none() && !filtering {
            self.anchor = self.selected;
        }
        let mut clicked = None;
        ui.horizontal_wrapped(|ui| {
            ui.heading("场景");
            ui.weak(format!("{} 个节点", t.nodes.len()));
            if ui.button("撤销").clicked() {
                self.action = Some(Action::History(false));
            }
            if ui.button("重做").clicked() {
                self.action = Some(Action::History(true));
            }
        });
        rayweft_ui::card(ui, |ui| self.toolbar(ui, w, editor));
        ui.horizontal_wrapped(|ui| {
            if let Some(id) = camera.filter(|id| t.nodes.contains_key(id))
                && ui
                    .button("定位相机")
                    .on_hover_text(format!("清除筛选并选中当前相机：{}", t.nodes[&id].name))
                    .clicked()
            {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.dirty = true;
                }
                // 与普通行点击共用文档选择、展开祖先和滚动路径。
                clicked = Some(id);
            }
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
        if let Some(editor) = editor {
            ui.horizontal_wrapped(|ui| {
                let kind = if filtering { "框候选" } else { "已选" };
                ui.label(format!("{kind} {}", editor.checked_count()));
                let clear = if filtering { "清空候选" } else { "清空选择" };
                if ui
                    .add_enabled(editor.checked_count() > 0, egui::Button::new(clear))
                    .clicked()
                {
                    self.marks = Some(Marks::Clear);
                    self.anchor = None;
                }
                #[cfg(windows)]
                {
                    // 裁剪框候选只是过滤草稿，不能当作导出选集；有真实选集时才可另存。
                    ui.add_enabled_ui(!filtering && editor.checked_count() != 0, |ui| {
                        // 与“保存模型”共用系统文件类型列表，避免先在树内再选一次格式。
                        let help = if filtering {
                            "裁剪框候选不是导出选集；请先选择模型或组合。"
                        } else {
                            "保存所选模型分支，保留世界位置。在文件框中选择格式。"
                        };
                        if ui.button("另存选中…").on_hover_text(help).clicked() {
                            self.save_selection = true;
                        }
                    });
                }
                ui.weak("Ctrl 切换 · Shift 连选").on_hover_text(
                    "单击只选这一行。行末方框、Ctrl 和 Shift 共用同一份选择；编辑裁剪框时方框改为编辑过滤候选，不参与导出。",
                );
            });
        }
        ui.separator();
        if self.dirty {
            self.rebuild(t);
        }
        if !self.filter.trim().is_empty() {
            ui.weak(format!("找到 {} 个节点", self.visible.len()));
        }
        // show_rows、真实控件和定位计算必须共用同一行距。
        let row = ui.spacing().interact_size.y.max(34.);
        ui.spacing_mut().item_spacing.y = 3.;
        let mut area = egui::ScrollArea::vertical()
            .min_scrolled_height(row)
            .auto_shrink([false, false]);
        #[cfg(windows)]
        let mut save_row = None;
        if self.scroll {
            self.scroll = false;
            if let Some(i) = self
                .selected
                .and_then(|id| self.positions.get(&id).copied())
            {
                area = area.vertical_scroll_offset(
                    (i as f32 * (row + ui.spacing().item_spacing.y) - ui.available_height() * 0.4)
                        .max(0.),
                );
            }
        }
        area.show_rows(ui, row, self.visible.len(), |ui, range| {
            for i in range {
                let (id, depth) = self.visible[i];
                let n = &t.nodes[&id];
                ui.push_id((w.id(), id.to_bits()), |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(row);
                        let indent =
                            (depth as f32 * 17.).min((ui.available_width() - 210.).max(0.));
                        ui.add_space(indent);
                        if n.children.is_empty() || !self.filter.trim().is_empty() {
                            ui.add_space(26. + ui.spacing().item_spacing.x);
                        } else if ui
                            .add_sized(
                                [26., row],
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
                        let response = node_row(
                            ui,
                            n,
                            Some(id) == camera,
                            // 行高亮与勾选框共用同一活动集：普通模式是选集，裁剪模式是候选草稿。
                            editor.map_or(Some(id) == self.selected, |editor| editor.checked(id)),
                            row,
                            badge(w, id, filter),
                            editor.is_some(),
                        );
                        #[cfg(windows)]
                        response.context_menu(|ui| {
                            if ui.button("另存选中…").clicked() {
                                save_row = Some(id);
                                ui.close();
                            }
                        });
                        let toggle = if let Some(editor) = editor {
                            let mut checked = editor.checked(id);
                            ui.checkbox(&mut checked, "")
                                .on_hover_text(if filtering {
                                    format!("切换「{}」的候选状态", n.name)
                                } else {
                                    format!("切换「{}」的选择状态", n.name)
                                })
                                .changed()
                        } else {
                            false
                        };
                        let keys = ui.input(|input| input.modifiers);
                        if toggle
                            || (response.clicked() && (keys.command || keys.ctrl || keys.shift))
                        {
                            self.marks = Some(self.mark_rows(i, keys.shift, filtering));
                        } else if response.clicked() {
                            clicked = Some(id);
                        }
                    });
                });
            }
        });
        #[cfg(windows)]
        {
            self.save_row = save_row;
        }
        clicked
    }
}

#[cfg(test)]
#[path = "../tests/unit/outliner.rs"]
mod tests;
