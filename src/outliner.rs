mod drag;
mod eyes;
use crate::selection_edit::{Controls, Intent};
use crate::transform_panel::{Action, Editor, Marks};
use bevy_ecs::entity::Entity;
use bevy_ecs::world::World;
use rayweft_view::hierarchy::{Forest, Trees};
use rayweft_view::{clipping::Filter, transforms::clips::clip};
use std::collections::HashSet;
#[derive(Default)]
pub struct Outliner {
    pub open: bool,
    pub stamp: Option<(u64, u64)>,
    pub model: Outline,
}
struct Move {
    world: bevy_ecs::world::WorldId,
    revision: u64,
    ids: Vec<Entity>,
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
    visible_revision: Option<u64>,
    dirty: bool,
    scroll: bool,
    filter: String,
    name: String,
    editing: Option<(Entity, std::sync::Arc<str>)>,
    moving: Option<Move>,
    drag: drag::Drag,
    eyes: eyes::Eyes,
    intent: Option<Intent>,
    edit: Controls,
    /// 本帧是否有文本框持有键盘焦点；供协作写入判断人是否正在编辑。
    typing: bool,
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

fn row_height(ui: &egui::Ui) -> f32 {
    ui.spacing().interact_size.y.max(34.)
}

// 先给右侧状态留位置，再省略过长的名称。折叠按钮与名称的点击区域分离，
// 徽标留在行内，选中灯具时也能看清实际驱动视口的相机。
fn node_row(
    ui: &mut egui::Ui,
    node: &rayweft_view::hierarchy::Branch,
    current: bool,
    selected: bool,
    badge: Option<(&str, egui::Color32)>,
    checkbox: bool,
    draggable: bool,
) -> egui::Response {
    // 眼睛与复选框固定在右侧，不挤占左侧缩进，也不随树深度改变横向位置。
    let space = eyes::EYE
        + ui.spacing().item_spacing.x
        + if checkbox {
            ui.spacing().interact_size.x.max(ui.spacing().icon_width) + ui.spacing().item_spacing.x
        } else {
            0.
        };
    // 可拖行同时感应点击与拖动：没越过阈值仍是原来的点击、复选和右键另存。
    let sense = if draggable {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2((ui.available_width() - space).max(1.), row_height(ui)),
        sense,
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
                    self.action = Some(Action::Group(name.clone(), Some(handle(id))));
                }
                let filtering = Trees.editing_filter(w);
                let multiple = !filtering && Trees.members(w).nth(1).is_some();
                if ui
                    .add_enabled(multiple, egui::Button::new("用所选对象建组"))
                    .on_hover_text("Ctrl+G · 以名称框草稿建组，保留世界位置和树顺序")
                    .on_disabled_hover_text("请至少选择两个对象；跨层级请用直接选择模式")
                    .clicked()
                {
                    self.intent = Some(Intent::Group(name));
                }
                if !filtering && ui.button("移动").clicked() {
                    self.moving = Some(Move {
                        world: w.id(),
                        revision: t.revision,
                        ids: Trees.members(w).collect(),
                    });
                }
                let label = if filtering {
                    "删除此框…"
                } else {
                    "删除…"
                };
                if ui
                    .button(egui::RichText::new(label).color(ui.visuals().error_fg_color))
                    .clicked()
                {
                    self.intent = Some(if filtering {
                        Intent::DeleteClip
                    } else {
                        Intent::Delete
                    });
                }
            }
        });
        if let Some(moving) = &self.moving {
            // 等待挑选新父级期间允许换选，但换文档、改树或进入过滤编辑不能沿用旧来源。
            if moving.world != w.id() || moving.revision != t.revision || Trees.editing_filter(w) {
                self.moving = None;
            } else {
                use rayweft_view::transforms::organize::{DropAt, relocate};
                let mut done = false;
                ui.horizontal_wrapped(|ui| {
                    if let [id] = moving.ids.as_slice() {
                        ui.label(format!("移动「{}」", t.nodes[id].name));
                    } else {
                        ui.label(format!("移动 {} 项", moving.ids.len()));
                    }
                    if let Some(p) = selected.filter(|p| !moving.ids.contains(p))
                        && ui.button("挂到所选节点").clicked()
                    {
                        let op = relocate(w, &moving.ids, DropAt::Inside(p));
                        // 继承规则随新父级求值：会改变显示时先列出受影响项再确认。
                        if let Some(op) = self.eyes.propose(w, t, &moving.ids, Some(p), op) {
                            self.action = Some(Action::Operation(op));
                        }
                        done = true;
                    }
                    if ui.button("移到根层").clicked() {
                        let op = relocate(w, &moving.ids, DropAt::Root);
                        if let Some(op) = self.eyes.propose(w, t, &moving.ids, None, op) {
                            self.action = Some(Action::Operation(op));
                        }
                        done = true;
                    }
                    done |= ui.button("取消移动").clicked();
                });
                if done {
                    self.moving = None;
                }
            }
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
        self.visible_revision = Some(t.revision);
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
    pub(crate) fn edit_modal(&self) -> bool {
        self.edit.modal()
    }

    /// 任一模态确认框打开：结构编辑或显示状态。
    pub(crate) fn dialog_open(&self) -> bool {
        self.edit_modal() || self.eyes.modal()
    }

    /// 协作写入要避开的进行中状态：拖动、选父级、文本编辑、待处理意图与确认框。
    pub(crate) fn collaboration_busy(&self) -> bool {
        self.edit_modal()
            || self.edit.busy()
            || self.moving.is_some()
            || self.drag.active()
            || self.drag.count() > 0
            || self.eyes.modal()
            || self.intent.is_some()
            || self.typing
    }

    pub(crate) fn cancel_edit(&mut self) {
        self.edit = Default::default();
        self.intent = None;
        self.moving = None;
        self.drag = Default::default();
    }

    pub(crate) fn hidden_count(&mut self, w: &mut World, ids: &[Entity]) -> usize {
        if self.collapsed.is_empty() && self.filter.trim().is_empty() {
            return 0;
        }
        // 主视口也可能在实体树窗口关闭后发起删除。只在请求时同步一次折叠和搜索投影。
        if self.dirty || self.visible_revision != Some(Trees.revision(w)) {
            self.rebuild(Trees.get(w));
        }
        ids.iter()
            .filter(|&id| !self.positions.contains_key(id))
            .count()
    }

    fn shortcut(&self, ctx: &egui::Context, w: &World) -> Option<Intent> {
        if self.drag.active()
            || ctx.text_edit_focused()
            || egui::Popup::is_any_open(ctx)
            || ctx.dragged_id().is_some()
            || Trees.editing_filter(w)
            || Trees.selected(w).is_none()
        {
            return None;
        }
        ctx.input(|i| {
            if !i.focused || i.pointer.any_down() || i.pointer.any_released() {
                return None;
            }
            i.events.iter().find_map(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                else {
                    return None;
                };
                match key {
                    egui::Key::Delete if modifiers.is_none() => Some(Intent::Delete),
                    egui::Key::G if modifiers.matches_exact(egui::Modifiers::CTRL) => {
                        let draft = self.editing.as_ref().filter(|(id, label)| {
                            Some(*id) == Trees.selected(w)
                                && !self.name.trim().is_empty()
                                && self.name != label.as_ref()
                        });
                        Some(Intent::Group(if draft.is_some() {
                            self.name.clone()
                        } else {
                            "新建组合".into()
                        }))
                    }
                    _ => None,
                }
            })
        })
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        w: &mut World,
        camera: Option<Entity>,
        editor: Option<&Editor>,
    ) -> Option<Entity> {
        // 改名、查找或显示状态名称的文本框聚焦期间也算忙碌，协作写入不得打断输入。
        self.typing = ui.ctx().text_edit_focused();
        if self.edit.modal() || self.eyes.modal() {
            // 保留实体树背景和滚动位置，但不把确认点击透传到下面的树行。
            ui.disable();
            self.contents(ui, w, camera, editor);
            if self.edit.modal() {
                self.edit.show(ui.ctx());
                if let Some(action) = self.edit.take() {
                    self.action = Some(action);
                }
            }
            if self.eyes.modal() {
                self.eyes.show_dialog(ui.ctx(), w, &mut self.action);
            }
            return None;
        }
        let shortcut = ui
            .is_enabled()
            .then(|| self.shortcut(ui.ctx(), w))
            .flatten();
        let clicked = self.contents(ui, w, camera, editor);
        // 一帧只分发一个意图，避免行点击或改选把旧动作留给下一帧。
        if clicked.is_some() || self.marks.is_some() || self.action.is_some() {
            self.intent = None;
            return clicked;
        }
        if let Some(intent) = self.intent.take().or(shortcut) {
            self.moving = None;
            let mut edit = std::mem::take(&mut self.edit);
            self.error = edit
                .begin(w, editor, self, intent)
                .err()
                .map(|e| format!("{e:#}"));
            self.action = edit.take();
            self.edit = edit;
            ui.ctx().request_repaint();
        }
        clicked
    }

    fn contents(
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
            use rayweft_view::transforms::{Origin, Transforms};
            let from_ai = |redo| Transforms.history_origin(w, redo) == Some(Origin::Ai);
            if ui
                .button(if from_ai(false) {
                    "撤销 AI"
                } else {
                    "撤销"
                })
                .clicked()
            {
                self.action = Some(Action::History(false));
            }
            if ui
                .button(if from_ai(true) { "重做 AI" } else { "重做" })
                .clicked()
            {
                self.action = Some(Action::History(true));
            }
        });
        rayweft_ui::card(ui, |ui| self.state_header(ui, w, filtering));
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
        if self.dirty || self.visible_revision != Some(t.revision) {
            self.rebuild(t);
        }
        if !self.filter.trim().is_empty() {
            ui.weak(format!("找到 {} 个节点", self.visible.len()));
        }
        // show_rows、真实控件和定位计算必须共用同一行距。
        let row = row_height(ui);
        ui.spacing_mut().item_spacing.y = 3.;
        // 搜索把树压平成匹配行，看不到真实同级；裁剪框候选编辑期间整个拖放关闭。
        let searching = !self.filter.trim().is_empty();
        let draggable =
            !filtering && self.moving.is_none() && ui.is_enabled() && ui.input(|i| i.focused);
        if draggable {
            self.drag.expire(w);
        } else {
            self.drag.cancel();
        }
        if self.drag.count() > 0 {
            self.eyes.notice = None;
        }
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
        // 列表下方固定留一条根层落点带：拖动时显示落点说明或非法原因，平时留白。
        let band = 26.;
        let mut list = ui.available_rect_before_wrap();
        list.max.y = (list.max.y - band - ui.spacing().item_spacing.y).max(list.min.y);
        let rows = ui
            .scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
                area.show_rows(ui, row, self.visible.len(), |ui, range| {
                    let mut rects: Vec<drag::Row> = Vec::with_capacity(range.len());
                    for i in range {
                        let (id, depth) = self.visible[i];
                        let n = &t.nodes[&id];
                        let rect = ui
                            .push_id((w.id(), id.to_bits()), |ui| {
                                ui.horizontal(|ui| {
                                    ui.set_height(row);
                                    let indent = (depth as f32 * 17.)
                                        .min((ui.available_width() - 210.).max(0.));
                                    ui.add_space(indent);
                                    if n.children.is_empty() || searching {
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
                                    // 行高亮与勾选框共用同一活动集：普通模式是选集，裁剪模式是候选草稿。
                                    let selected = editor
                                        .map_or(Some(id) == self.selected, |editor| {
                                            editor.checked(id)
                                        });
                                    let response = node_row(
                                        ui,
                                        n,
                                        Some(id) == camera,
                                        selected,
                                        badge(w, id, filter),
                                        editor.is_some(),
                                        draggable,
                                    );
                                    if draggable && let Err(e) = self.drag.observe(w, id, &response)
                                    {
                                        self.drag.cancel();
                                        self.error = Some(format!("{e:#}"));
                                    }
                                    #[cfg(windows)]
                                    response.context_menu(|ui| {
                                        if ui.button("另存选中…").clicked() {
                                            save_row = Some(id);
                                            ui.close();
                                        }
                                    });
                                    // 单独命中：不进入行的点击、拖动和复选逻辑。
                                    self.eye(ui, w, id, row);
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
                                        || (response.clicked()
                                            && (keys.command || keys.ctrl || keys.shift))
                                    {
                                        self.marks = Some(self.mark_rows(i, keys.shift, filtering));
                                    } else if response.clicked() {
                                        clicked = Some(id);
                                    }
                                })
                                .response
                                .rect
                            })
                            .inner;
                        rects.push((id, rect, depth));
                    }
                    rects
                })
                .inner
            })
            .inner;
        // 落点只用本帧可见行的矩形和根层带判定，不扫描整棵树。
        let band_rect =
            egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), band));
        let _ = ui.allocate_rect(band_rect, egui::Sense::hover());
        let clip = list.intersect(ui.clip_rect());
        let pointer = ui
            .input(|i| i.pointer.interact_pos())
            .filter(|&p| ui.clip_rect().contains(p) && (clip.contains(p) || band_rect.contains(p)));
        let target = self.drag.target(w, pointer, &rows, band_rect, searching);
        // 重挂继承预览：只在真的拖动且落点合法时按新父级计算；父级不变复用缓存，不每帧遍历。
        if !self.drag.active() {
            self.eyes.drag_preview = None;
        }
        let (preview_hidden, preview_shown) =
            match (self.drag.active(), target.as_ref().filter(|t| t.valid)) {
                (true, Some(drop)) => {
                    let parent = eyes::drop_parent(w, drop.at);
                    self.eyes.drag_changes(w, t, &self.drag, parent)
                }
                _ => (0, 0),
            };
        let other_states = self
            .eyes
            .drag_preview
            .as_ref()
            .filter(|_| target.as_ref().is_some_and(|d| d.valid))
            .map_or(0, |(_, changes)| {
                changes
                    .iter()
                    .filter(|c| c.id != rayweft_view::display::current(w))
                    .count()
            });
        if self.drag.active() {
            use rayweft_view::transforms::organize::DropAt;
            let source = ui.visuals().selection.stroke.color.gamma_multiply(0.55);
            let painter = ui.painter().with_clip_rect(clip);
            for &(id, rect, _) in &rows {
                if self.drag.carries(id) {
                    painter.rect_stroke(
                        rect.shrink(1.),
                        6.,
                        egui::Stroke::new(1., source),
                        egui::StrokeKind::Inside,
                    );
                }
            }
            if let Some(target) = &target {
                drag::paint(ui, target, &rows, clip);
            }
            // 根层落点带：显示当前落点说明、非法原因或操作提示。
            let visuals = ui.visuals();
            let root = target.as_ref().is_some_and(|t| t.at == DropAt::Root);
            if root {
                ui.painter()
                    .rect_filled(band_rect, 6., visuals.selection.bg_fill);
            } else {
                ui.painter().rect_stroke(
                    band_rect.shrink(0.5),
                    6.,
                    egui::Stroke::new(1., visuals.widgets.noninteractive.bg_stroke.color),
                    egui::StrokeKind::Inside,
                );
            }
            let (text, color) = match &target {
                Some(target) if !target.valid => (target.reason.to_owned(), visuals.error_fg_color),
                Some(target) => {
                    let name = |id: Entity| t.nodes.get(&id).map_or("?", |n| n.name.as_ref());
                    let text = match target.at {
                        DropAt::Root => "松手：移到根层".to_owned(),
                        DropAt::Before(id) => format!("松手：插到「{}」之前", name(id)),
                        DropAt::After(id) => format!("松手：插到「{}」之后", name(id)),
                        DropAt::Inside(id) => format!("松手：挂入「{}」", name(id)),
                    };
                    (text, visuals.selection.stroke.color)
                }
                None => (
                    "上/下缘同级插位 · 中央挂入 · 拖到此处移到根层".to_owned(),
                    visuals.weak_text_color(),
                ),
            };
            let feedback = format!("{} 个分支 · {text}", self.drag.count());
            let feedback = if preview_hidden + preview_shown == 0 {
                feedback
            } else {
                format!("{feedback} · 继承后 {preview_hidden} 项隐藏、{preview_shown} 项显示")
            };
            let feedback = if other_states == 0 {
                feedback
            } else {
                format!("另影响 {other_states} 个显示状态，松手预览 · {feedback}")
            };
            ui.put(
                band_rect.shrink2(egui::vec2(6., 0.)),
                egui::Label::new(egui::RichText::new(feedback).small().color(color))
                    .selectable(false)
                    .truncate(),
            );
        } else if draggable {
            ui.painter().text(
                band_rect.center(),
                egui::Align2::CENTER_CENTER,
                "拖动行：上/下缘插位 · 中央挂入 · 此处移到根层",
                egui::TextStyle::Small.resolve(ui.style()),
                ui.visuals().weak_text_color(),
            );
        }
        // 失焦或指针捕获丢失不能推定为松手，更不能沿用上一帧的落点。
        if !draggable || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.drag.cancel();
        } else if ui.input(|i| i.pointer.primary_released()) {
            if let Some(Action::Operation(op)) = self.drag.release(w, target) {
                if other_states != 0
                    && let Some((_, change)) = self.eyes.drag_preview.take()
                {
                    // 行内只能预览当前机位的数量；其他机位的变化必须先列出，再允许落盘。
                    self.eyes.dialog = Some(eyes::Dialog::Move { op, change });
                    ui.ctx().request_repaint();
                } else {
                    self.action = Some(Action::Operation(op));
                }
                if other_states == 0 && preview_hidden + preview_shown != 0 {
                    self.eyes.notice = Some(format!(
                        "重挂后 {preview_hidden} 项因继承隐藏、{preview_shown} 项显示（可看行首眼睛）"
                    ));
                }
            }
        } else if !ui.input(|i| i.pointer.primary_down()) {
            self.drag.cancel();
        }
        #[cfg(windows)]
        {
            self.save_row = save_row;
        }
        if clicked.is_some() || self.marks.is_some() {
            self.eyes.notice = None;
        }
        clicked
    }
}

#[cfg(test)]
#[path = "../tests/unit/outliner.rs"]
mod tests;
