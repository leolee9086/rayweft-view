//! 树头的显示状态管理与树行眼睛。显示求值在 `rayweft_view::display`，这里只读结果并派发文档操作。
use super::{Outline, drag};
use crate::transform_panel::Action;
use bevy_ecs::{entity::Entity, world::World};
use rayweft_view::{
    camera::Views,
    display::{self, Edit, Rule},
    display_impact::{Impact, changes as preview_move},
    hierarchy::{Forest, Trees},
    scene::Node,
    transforms::{Transforms, operation::Operation},
};

/// 树行眼睛的宽度；与行高一起固定，输入帧之间不漂移。
pub(super) const EYE: f32 = 24.;

/// 树头显示状态的临时交互：重命名草稿、删除改绑/绑定机位/重挂确认弹窗和提示。
#[derive(Default)]
pub(super) struct Eyes {
    pub(super) rename: Option<String>,
    pub(super) dialog: Option<Dialog>,
    pub(super) remove: Option<u64>,
    pub(super) replacement: Option<u64>,
    pub(super) camera: Option<Entity>,
    pub(super) bind_state: Option<u64>,
    /// 重挂后的继承变化提示，留到下一次行点击或新的拖动。
    pub(super) notice: Option<String>,
    /// 拖动中按新父级缓存的继承预览：父级不变不重算。
    pub(super) drag_preview: Option<(Option<Entity>, Preview)>,
}

pub(super) enum Dialog {
    Remove,
    Bind,
    Move { op: Operation, change: Preview },
}

type Preview = Vec<Impact>;

/// 切换落点时才求值。当前状态在拖动带显示数量；其他机位的变化会单列确认。
fn counts(w: &World, preview: &Preview) -> (usize, usize) {
    preview
        .iter()
        .find(|c| c.id == display::current(w))
        .map_or((0, 0), |c| (c.hidden, c.shown))
}

/// 拖动落点对应的新父级：根层为空，中央挂入该行，上下缘取该行的父级。
pub(super) fn drop_parent(
    w: &World,
    at: rayweft_view::transforms::organize::DropAt,
) -> Option<Entity> {
    use rayweft_view::transforms::organize::DropAt;
    match at {
        DropAt::Root => None,
        DropAt::Inside(id) => Some(id),
        DropAt::Before(id) | DropAt::After(id) => w.get::<Node>(id).and_then(|n| n.parent),
    }
}

/// 每行眼睛的稳定标识，测试和悬停提示共用。
pub(super) fn eye_id(world: bevy_ecs::world::WorldId, id: Entity) -> egui::Id {
    egui::Id::new(("tree-eye", world, id))
}

fn state_name(states: &[display::Info], id: u64) -> String {
    states
        .iter()
        .find(|s| s.id == id)
        .map_or_else(|| "（无状态）".to_owned(), |s| s.name.clone())
}

/// “仅此机位”的副本名：避开已有名称，不覆盖别的状态。
fn copy_name(states: &[display::Info], base: &str) -> String {
    let mut name = format!("{base} 副本");
    let mut n = 2;
    while states.iter().any(|s| s.name == name) {
        name = format!("{base} 副本 {n}");
        n += 1;
    }
    name
}

impl Eyes {
    pub(super) fn modal(&self) -> bool {
        self.dialog.is_some()
    }

    /// 重挂预览：继承不会改变显示时返回要直接派发的操作；会改变时先打开确认框。
    pub(super) fn propose(
        &mut self,
        w: &World,
        t: &Forest,
        ids: &[Entity],
        parent: Option<Entity>,
        op: Operation,
    ) -> Option<Operation> {
        let change = Transforms
            .branch_roots(w, ids)
            .map(|roots| preview_move(w, t, &roots, parent))
            .unwrap_or_default();
        if change.is_empty() {
            Some(op)
        } else {
            self.dialog = Some(Dialog::Move { op, change });
            None
        }
    }

    /// 拖动中按新父级缓存继承预览；父级不变直接复用，避免每帧遍历被搬分支。
    pub(super) fn drag_changes(
        &mut self,
        w: &World,
        t: &Forest,
        drag: &drag::Drag,
        parent: Option<Entity>,
    ) -> (usize, usize) {
        if let Some((key, preview)) = &self.drag_preview
            && *key == parent
        {
            return counts(w, preview);
        }
        let preview = preview_move(w, t, drag.roots(), parent);
        let counts = counts(w, &preview);
        self.drag_preview = Some((parent, preview));
        counts
    }

    /// 显示状态弹窗：删除改绑、绑定已有相机、重挂继承确认。确认后才生成文档操作。
    pub(super) fn show_dialog(
        &mut self,
        ctx: &egui::Context,
        w: &World,
        action: &mut Option<Action>,
    ) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let states = display::list(w);
        let current = display::current(w);
        let mut confirm = false;
        let mut cancel = false;
        let mut ready = true;
        let mut accept = "确认";
        let modal = egui::Modal::new("tree-display-dialog".into()).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 48.).clamp(240., 400.));
            match &mut dialog {
                Dialog::Remove => {
                    accept = "确认删除";
                    ui.heading("删除显示状态");
                    let mut target = self
                        .remove
                        .filter(|id| states.iter().any(|s| s.id == *id))
                        .unwrap_or(current);
                    ui.horizontal(|ui| {
                        ui.label("删除");
                        egui::ComboBox::from_id_salt("tree-display-remove-state")
                            .selected_text(state_name(&states, target))
                            .show_ui(ui, |ui| {
                                for s in &states {
                                    let label = format!("{}（{} 机位）", s.name, s.users);
                                    if ui.selectable_label(s.id == target, label).clicked() {
                                        target = s.id;
                                    }
                                }
                            });
                    });
                    self.remove = Some(target);
                    let mut replacement = self
                        .replacement
                        .filter(|id| *id != target && states.iter().any(|s| s.id == *id))
                        .or_else(|| states.iter().find(|s| s.id != target).map(|s| s.id));
                    ui.horizontal(|ui| {
                        ui.label("机位改绑到");
                        egui::ComboBox::from_id_salt("tree-display-remove-replacement")
                            .selected_text(replacement.map_or_else(
                                || "（没有其他状态）".to_owned(),
                                |r| state_name(&states, r),
                            ))
                            .show_ui(ui, |ui| {
                                for s in &states {
                                    if s.id == target {
                                        continue;
                                    }
                                    let label = format!("{}（{} 机位）", s.name, s.users);
                                    if ui
                                        .selectable_label(replacement == Some(s.id), label)
                                        .clicked()
                                    {
                                        replacement = Some(s.id);
                                    }
                                }
                            });
                    });
                    self.replacement = replacement;
                    ui.weak("原使用该状态的机位会改绑到替代状态，不留空引用。");
                    ready = states.len() > 1 && replacement.is_some_and(|r| r != target);
                    if states.len() < 2 {
                        ui.colored_label(ui.visuals().error_fg_color, "至少保留一个显示状态");
                    }
                }
                Dialog::Bind => {
                    accept = "确认绑定";
                    ui.heading("绑定已有相机");
                    let shots = Views::read(w).shots();
                    let mut camera = self
                        .camera
                        .filter(|id| shots.iter().any(|s| s.id == *id))
                        .or_else(|| shots.first().map(|s| s.id));
                    ui.horizontal(|ui| {
                        ui.label("机位");
                        egui::ComboBox::from_id_salt("tree-display-bind-camera")
                            .selected_text(
                                camera
                                    .and_then(|c| shots.iter().find(|s| s.id == c))
                                    .map_or("（没有机位）", |s| s.name),
                            )
                            .show_ui(ui, |ui| {
                                for s in &shots {
                                    if ui.selectable_label(camera == Some(s.id), s.name).clicked() {
                                        camera = Some(s.id);
                                    }
                                }
                            });
                    });
                    self.camera = camera;
                    let mut state = self
                        .bind_state
                        .filter(|id| states.iter().any(|s| s.id == *id))
                        .unwrap_or(current);
                    ui.horizontal(|ui| {
                        ui.label("显示状态");
                        egui::ComboBox::from_id_salt("tree-display-bind-state")
                            .selected_text(state_name(&states, state))
                            .show_ui(ui, |ui| {
                                for s in &states {
                                    let label = format!("{}（{} 机位）", s.name, s.users);
                                    if ui.selectable_label(s.id == state, label).clicked() {
                                        state = s.id;
                                    }
                                }
                            });
                    });
                    self.bind_state = Some(state);
                    ui.weak("只改变所选机位的显示状态引用，其他机位不动。");
                    ready = camera.is_some() && states.iter().any(|s| s.id == state);
                    if shots.is_empty() {
                        ui.colored_label(ui.visuals().error_fg_color, "还没有已记机位");
                    }
                }
                Dialog::Move { change, .. } => {
                    accept = "确认重挂";
                    ui.heading("重挂会改变继承显示");
                    let forest = w.get_resource::<Forest>();
                    egui::ScrollArea::vertical()
                        .max_height(220.)
                        .show(ui, |ui| {
                            for state in change {
                                ui.strong(format!("「{}」", state.name));
                                ui.label(format!(
                                    "{} 项将隐藏，{} 项将显示：",
                                    state.hidden, state.shown
                                ));
                                for &(id, shown) in &state.examples {
                                    let what = if shown { "显示" } else { "隐藏" };
                                    let name = forest
                                        .and_then(|t| t.nodes.get(&id))
                                        .map_or("?", |n| n.name.as_ref());
                                    ui.weak(format!("{what}：{name}"));
                                }
                                if state.hidden + state.shown > state.examples.len() {
                                    ui.weak("…");
                                }
                            }
                        });
                    ui.weak("显式规则跟着对象走；继承规则随新父级求值，不改全局材质。");
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                cancel = ui.button("取消").clicked();
                confirm = ui.add_enabled(ready, egui::Button::new(accept)).clicked();
            });
        });
        if cancel || modal.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.dialog = None;
        } else if confirm {
            match dialog {
                Dialog::Remove => {
                    if let (Some(state), Some(replacement)) = (self.remove, self.replacement)
                        && state != replacement
                    {
                        *action = Some(Action::Operation(display::operation(
                            w,
                            Edit::Remove { state, replacement },
                        )));
                    }
                }
                Dialog::Bind => {
                    if let (Some(camera), Some(state)) = (self.camera, self.bind_state) {
                        *action = Some(Action::Operation(display::operation(
                            w,
                            Edit::Bind { camera, state },
                        )));
                    }
                }
                Dialog::Move { op, .. } => {
                    *action = Some(Action::Operation(op));
                }
            }
            self.dialog = None;
        } else {
            self.dialog = Some(dialog);
        }
        ctx.request_repaint();
    }
}

impl Outline {
    /// 树头显示状态：切换、引用机位数、仅此机位、重命名、删除改绑、绑定已有相机。
    pub(super) fn state_header(&mut self, ui: &mut egui::Ui, w: &World, filtering: bool) {
        let states = display::list(w);
        let current = display::current(w);
        let current_name = states
            .iter()
            .find(|s| s.id == current)
            .map(|s| s.name.clone());
        let users = states
            .iter()
            .find(|s| s.id == current)
            .map_or(0, |s| s.users);
        ui.horizontal_wrapped(|ui| {
            ui.label("显示");
            ui.add_enabled_ui(!states.is_empty(), |ui| {
                egui::ComboBox::from_id_salt("tree-display-state")
                    .selected_text(
                        current_name
                            .clone()
                            .unwrap_or_else(|| "（无状态）".to_owned()),
                    )
                    .show_ui(ui, |ui| {
                        for s in &states {
                            let label = if s.id == current {
                                format!("{}（当前）", s.name)
                            } else if s.users > 0 {
                                format!("{}（{} 机位）", s.name, s.users)
                            } else {
                                s.name.clone()
                            };
                            if ui.selectable_label(s.id == current, label).clicked()
                                && s.id != current
                            {
                                self.action = Some(Action::Operation(display::operation(
                                    w,
                                    Edit::Switch(s.id),
                                )));
                            }
                        }
                    });
            });
            if users > 1 {
                ui.colored_label(ui.visuals().warn_fg_color, format!("影响 {users} 个机位"))
                    .on_hover_text(
                        "这些机位共享同一份显示状态，修改会同时生效；需要独立时点“仅此机位”。",
                    );
            } else if users == 1 {
                ui.weak("1 个机位使用");
            }
            if ui
                .add_enabled(!states.is_empty(), egui::Button::new("仅此机位"))
                .on_hover_text("复制当前显示状态并只绑定当前机位；其他机位仍用原状态")
                .clicked()
            {
                let name = copy_name(&states, current_name.as_deref().unwrap_or("显示状态"));
                self.action = Some(Action::Operation(display::operation(
                    w,
                    Edit::Duplicate(name),
                )));
            }
            if ui
                .add_enabled(!states.is_empty(), egui::Button::new("重命名"))
                .clicked()
            {
                self.eyes.rename = Some(current_name.clone().unwrap_or_default());
            }
            if ui
                .add_enabled(states.len() > 1, egui::Button::new("删除…"))
                .on_disabled_hover_text("至少保留一个显示状态")
                .clicked()
            {
                self.eyes.dialog = Some(Dialog::Remove);
                self.eyes.remove = Some(current);
                self.eyes.replacement = states.iter().find(|s| s.id != current).map(|s| s.id);
            }
            let shots = Views::read(w).shots();
            if ui
                .add_enabled(
                    !shots.is_empty() && !states.is_empty(),
                    egui::Button::new("绑定机位…"),
                )
                .on_disabled_hover_text("还没有已记机位")
                .clicked()
            {
                self.eyes.dialog = Some(Dialog::Bind);
                self.eyes.camera = shots.first().map(|s| s.id);
                self.eyes.bind_state = Some(current);
            }
        });
        if self.eyes.rename.is_some() {
            let mut commit = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                ui.label("状态名");
                if let Some(draft) = &mut self.eyes.rename {
                    ui.add(
                        egui::TextEdit::singleline(draft)
                            .id(egui::Id::new("tree-display-name"))
                            .hint_text("输入显示状态名称")
                            .margin(egui::Margin::symmetric(8, 6))
                            .desired_width((ui.available_width() - 120.).max(80.)),
                    );
                }
                let named = self
                    .eyes
                    .rename
                    .as_ref()
                    .is_some_and(|n| !n.trim().is_empty());
                if ui.add_enabled(named, egui::Button::new("确定")).clicked() {
                    commit = true;
                }
                if ui.button("取消").clicked() {
                    cancel = true;
                }
            });
            if commit {
                if let Some(name) = self.eyes.rename.take() {
                    let name = name.trim().to_owned();
                    if !name.is_empty() {
                        self.action =
                            Some(Action::Operation(display::operation(w, Edit::Rename(name))));
                    }
                }
            } else if cancel {
                self.eyes.rename = None;
            }
        }
        // 选区显示规则只作用于真实选集；裁剪候选编辑期间不冒充选集。
        let members: Vec<Entity> = if filtering {
            Vec::new()
        } else {
            Trees.members(w).collect()
        };
        ui.horizontal_wrapped(|ui| {
            let enabled = !members.is_empty();
            let why = if filtering {
                "编辑裁剪候选时不改显示状态；请先改选模型"
            } else {
                "请先选择对象"
            };
            for (label, rule, tip) in [
                (
                    "显示所选",
                    Rule::Show,
                    "给所选分支设显式显示；子项自己的规则保留",
                ),
                (
                    "隐藏所选",
                    Rule::Hide,
                    "给所选分支设显式隐藏；子项自己的规则保留",
                ),
                (
                    "恢复继承",
                    Rule::Inherit,
                    "清除所选分支的显式规则，跟随父级",
                ),
            ] {
                if ui
                    .add_enabled(enabled, egui::Button::new(label))
                    .on_hover_text(tip)
                    .on_disabled_hover_text(why)
                    .clicked()
                {
                    self.action = Some(Action::Operation(display::operation(
                        w,
                        Edit::Set(members.clone(), rule),
                    )));
                }
            }
        });
        if let Some(notice) = &self.eyes.notice {
            ui.colored_label(ui.visuals().warn_fg_color, notice);
        }
    }

    /// 树行眼睛：独立按钮，不进入行的点击与拖动判定，也不改选区。
    pub(super) fn eye(&mut self, ui: &mut egui::Ui, w: &World, id: Entity, row: f32) -> bool {
        let eye = display::eye(w, id);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(EYE, row), egui::Sense::hover());
        let response = ui.interact(rect, eye_id(w.id(), id), egui::Sense::click());
        let v = ui.visuals();
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, 5., v.widgets.hovered.weak_bg_fill);
        }
        // local==Hide 时 blocked_by 指向自己，只有祖先阻挡才算被遮挡。
        let blocker = eye.blocked_by.filter(|b| *b != id);
        let blocked = blocker.is_some();
        let color = if blocked {
            v.warn_fg_color
        } else if eye.visible {
            v.text_color()
        } else {
            v.weak_text_color()
        };
        paint_eye(ui.painter(), rect, eye.visible, eye.partial, blocked, color);
        let local = match eye.local {
            Rule::Inherit => "继承",
            Rule::Show => "显式显示",
            Rule::Hide => "显式隐藏",
        };
        let forest = w.get_resource::<Forest>();
        let label = |id: Entity| {
            forest
                .and_then(|t| t.nodes.get(&id))
                .map_or_else(|| "?".to_owned(), |n| n.name.to_string())
        };
        let state = match (blocker, eye.visible, eye.partial) {
            (Some(blocker), _, _) => format!("被「{}」隐藏", label(blocker)),
            (None, true, true) => "部分子项隐藏".to_owned(),
            (None, true, false) => "可见".to_owned(),
            (None, false, _) => "隐藏".to_owned(),
        };
        let click = if eye.visible {
            "点击隐藏本行整枝"
        } else if blocked {
            "点击设为显式显示；祖先仍隐藏时不可见"
        } else {
            "点击显式显示本行整枝"
        };
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!(
                "{}\n局部规则：{local}\n{state}\n{click}",
                label(id)
            ));
        if response.clicked() {
            let rule = if eye.visible { Rule::Hide } else { Rule::Show };
            self.action = Some(Action::Operation(display::operation(
                w,
                Edit::Set(vec![id], rule),
            )));
            return true;
        }
        false
    }
}

/// 眼睛图标：轮廓 + 瞳孔；被祖先挡住画斜杠，部分可见画空心瞳孔，隐藏不画瞳孔。
fn paint_eye(
    painter: &egui::Painter,
    rect: egui::Rect,
    visible: bool,
    partial: bool,
    blocked: bool,
    color: egui::Color32,
) {
    let center = rect.center();
    let half = 8.;
    let rise = 4.5;
    let stroke = egui::Stroke::new(1.2, color);
    let mut upper = Vec::with_capacity(9);
    let mut lower = Vec::with_capacity(9);
    for i in 0..=8 {
        let t = i as f32 / 8.;
        let x = center.x - half + 2. * half * t;
        let y = (std::f32::consts::PI * t).sin() * rise;
        upper.push(egui::pos2(x, center.y - y));
        lower.push(egui::pos2(x, center.y + y));
    }
    painter.line(upper, stroke);
    painter.line(lower, stroke);
    if blocked {
        painter.line_segment(
            [center + egui::vec2(-7., 6.), center + egui::vec2(7., -6.)],
            egui::Stroke::new(1.4, color),
        );
    } else if visible && partial {
        painter.circle_stroke(center, 2.6, egui::Stroke::new(1.2, color));
    } else if visible {
        painter.circle_filled(center, 2.6, color);
    }
}
