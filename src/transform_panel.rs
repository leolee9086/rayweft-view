//! 检查器只保留当前实体的属性快照与编辑草稿。
pub(crate) mod clip_markers;
mod clips;
mod gizmo;
pub(crate) mod lamp_markers;
mod lights;
mod modifiers;
mod pinned;
pub(crate) use pinned::Pinned;
mod scrub;
mod selection;
use crate::input::{Binding, Gesture, Scope, Trigger, key, mouse};
pub(crate) use selection::Marks;
pub(crate) const HANDLE: Scope = Scope::region("transform.handle", "变换手柄");
pub(crate) const GRAB: Scope = Scope::region("transform.grab", "手柄拖动中");
pub(crate) const NUMERIC: Scope = Scope::region("properties.drag", "属性数值拖动");
pub(crate) fn register_inputs(
    ctx: &cordis::Context,
    bus: &std::sync::Arc<cordis_commands::Commands>,
) -> anyhow::Result<()> {
    use winit::{event::MouseButton as M, keyboard::KeyCode as K};
    Binding::state(
        "拖动变换手柄",
        HANDLE,
        Trigger::Drag,
        [mouse(M::Left)],
        Gesture::Start,
    )
    .mount(ctx, bus, "handle_drag")?;
    Binding::state(
        "取消手柄变换",
        GRAB,
        Trigger::Press,
        [key(K::Escape), mouse(M::Right)],
        Gesture::Cancel,
    )
    .mount(ctx, bus, "handle_cancel")?;
    Binding::on(
        "还原拖动前的数值",
        NUMERIC,
        Trigger::Press,
        [key(K::Escape)],
        |a: &mut crate::App, _| {
            if let Some(p) = a.view.as_mut().and_then(|v| v.panel.as_mut()) {
                p.transform.cancel_drag();
            }
            Ok(())
        },
    )
    .mount(ctx, bus, "numeric_cancel")
}
pub use modifiers::Edit as ModifierEdit;
use rayweft_view::trace::TransformRow;
use rayweft_view::transforms::PivotMode;
pub enum Action {
    StartBoundary(rayweft_view::gizmos::BoundaryStart),
    StartCorner(gizmo::CornerStart),
    StartDrag(Vec<String>, String, Option<[f32; 3]>, PivotMode),
    RemoteStart(Vec<String>, String, Option<[f32; 3]>, PivotMode),
    RemoteSample(String, Option<[f32; 3]>, Option<bool>),
    Drag([f32; 3], Option<bool>),
    World(Vec<String>, rayweft_view::transforms::WorldEdit, PivotMode),
    Reparent(String, Option<String>),
    Apply(String, rayweft_view::transforms::PoseEdit),
    Camera(rayweft_view::transforms::CameraEdit),
    History(bool),
    Modifier(String, ModifierEdit),
    Operation(rayweft_view::transforms::operation::Operation),
    Playback(rayweft_view::transforms::modifiers::Transport),
    Group(String, Option<String>),
    Rename(String, String),
    Delete(String),
}
type Marked = std::collections::BTreeSet<String>;

#[derive(Default)]
pub struct Editor {
    gizmo: gizmo::Gizmo,
    modifiers: modifiers::Controls,
    lamp: Option<lights::Controls>,
    clip: Option<clips::Controls>,
    marker_view: rayweft_view::gizmos::markers::MarkerView,
    pub deferred_cancel: bool,
    drag: Option<scrub::Scrub>,
    last_offset: Option<[f32; 3]>,
    marked: Marked,
    marks_revision: u64,
    pin_request: Option<pinned::Source>,
    shift: [f32; 3],
    pivot: [f32; 3],
    pivot_mode: PivotMode,
    center_error: Option<String>,
    center_dirty: bool,
    // 活动相机是叶节点，仅在明确选中它时跟踪导航造成的位置变化。
    marked_camera: Option<(bevy_ecs::entity::Entity, [f32; 3])>,
    turn: [f32; 3],
    factors: Option<[f32; 3]>,
    pub open: bool,
    pub refresh: bool,
    pub pending: Option<Action>,
    target: Option<(String, String)>,
    pub error: Option<String>,
    pub warning: Option<String>,
    row: Option<TransformRow>,
    position: [f32; 3],
    rotation: [f32; 3],
    scale: [f32; 3],
}
impl Editor {
    fn current_clip(&self) -> bool {
        self.row.as_ref().is_some_and(|row| row.kind == "clip")
    }

    pub fn viewport_editing(&self) -> bool {
        self.open || self.current_clip()
    }

    pub fn showing_entity(&self, selected: Option<bevy_ecs::entity::Entity>) -> bool {
        self.row
            .as_ref()
            .and_then(|row| row.entity.parse::<u64>().ok())
            == selected.map(|id| id.to_bits())
    }

    pub fn clear_closed_clip(&mut self) {
        if self.current_clip() {
            self.load(None);
        }
    }

    // 框属性里的多选通常是待包含或排除的家具。只有把框本身也加入多选，
    // 才把通用手柄交给整个选集，不能让移动裁剪面误搬走家具。
    fn targets_group(&self) -> bool {
        !self.marked.is_empty()
            && self
                .row
                .as_ref()
                .is_none_or(|r| r.kind != "clip" || self.marked.contains(&r.entity))
    }

    /// 描边跟随通用手柄的作用对象。
    pub(crate) fn outline_roots(
        &self,
        active: Option<bevy_ecs::entity::Entity>,
    ) -> impl Iterator<Item = bevy_ecs::entity::Entity> + '_ {
        let group = self.targets_group();
        let single = active.filter(|_| !group);
        single.into_iter().chain(
            self.marked
                .iter()
                .filter(move |_| group)
                .filter_map(|key| bevy_ecs::entity::Entity::try_from_bits(key.parse().ok()?)),
        )
    }
    pub fn sync_modifiers(
        &mut self,
        api: &rayweft_view::transforms::modifiers::Modifiers,
        w: &bevy_ecs::world::World,
        id: Option<bevy_ecs::entity::Entity>,
    ) -> bool {
        // 预览只移动世界姿态，避免逐帧重载局部输入框，保留未提交的旋转和缩放草稿。
        if let (Some(row), Some(id)) = (&mut self.row, id)
            && row.entity.parse::<u64>().ok() == Some(id.to_bits())
            && let Some(node) = w.get::<rayweft_view::scene::Node>(id)
        {
            row.world_position = node.global.w_axis.truncate().to_array();
        }
        self.marker_view.focus(id);
        let lamp_changed = lights::Controls::sync(&mut self.lamp, w, id);
        let clip_changed = clips::Controls::sync(&mut self.clip, w, id);
        self.modifiers.sync(api, w, id) || lamp_changed || clip_changed
    }
    /// 撤销创建时清除引用该实体的草稿，保留其余多选。
    pub fn forget(&mut self, id: bevy_ecs::entity::Entity) {
        let handle = id.to_bits().to_string();
        if self.marked.remove(&handle) {
            self.marks_changed();
            if self.marked_camera.is_some_and(|(camera, _)| camera == id) {
                self.marked_camera = None;
            }
            if self.marked.is_empty() {
                self.fix_pivot();
            }
        }
        if self
            .target
            .as_ref()
            .is_some_and(|(entity, _)| *entity == handle)
        {
            self.target = None;
        }
        if self.row.as_ref().is_some_and(|row| row.entity == handle) {
            self.load(None);
        }
    }
    /// 关闭属性窗时也保留失效通知；主视口和属性窗只消费一次。
    pub fn invalidate_center(&mut self) {
        if self.pivot_mode == PivotMode::SelectionCenter {
            self.center_dirty = true;
            self.gizmo.invalidate_frame();
        }
    }

    /// 显示用的中心只读完成态。执行时由事务重新从根快照取值。
    pub fn refresh_center(
        &mut self,
        api: &rayweft_view::transforms::Transforms,
        world: &bevy_ecs::world::World,
    ) -> bool {
        if self.pivot_mode != PivotMode::SelectionCenter {
            return false;
        }
        if !api.editing_idle(world) {
            // 播放、定位或远程手势可能临时改变显示值，结束后再读一次。
            self.center_dirty = true;
            return false;
        }
        if let Some((id, previous)) = &mut self.marked_camera
            && let Some(node) = world.get::<rayweft_view::scene::Node>(*id)
        {
            let position = node.global.w_axis.truncate().to_array();
            self.center_dirty |= *previous != position;
            *previous = position;
        }
        if !std::mem::take(&mut self.center_dirty) {
            return false;
        }
        let result = api.selection_center_handles(world, &self.marked);
        self.set_center(result, PivotMode::SelectionCenter);
        true
    }

    fn set_center(&mut self, result: anyhow::Result<[f32; 3]>, mode: PivotMode) {
        match result {
            Ok(point) => {
                if self.pivot != point {
                    self.gizmo.invalidate_frame();
                }
                self.pivot = point;
                self.pivot_mode = mode;
                self.center_error = None;
                self.center_dirty = false;
            }
            Err(err) => self.center_error = Some(err.to_string()),
        }
    }

    fn fix_pivot(&mut self) {
        self.pivot_mode = PivotMode::Fixed;
        self.center_error = None;
        self.center_dirty = false;
        if self.marked.is_empty() {
            self.marked_camera = None;
        }
    }

    /// 手柄的绘制中心就是数值条和视口共用的世界枢轴。
    fn world_pivot(&self, row: &TransformRow) -> [f32; 3] {
        if self.targets_group() {
            self.pivot
        } else if row.kind == "clip" {
            self.gizmo.box_pivot().unwrap_or(row.world_position)
        } else {
            row.world_position
        }
    }

    fn begin_drag(&mut self, name: String, pivot: [f32; 3]) -> bool {
        let Some(row) = &self.row else { return false };
        if self.pending.is_some() || self.drag.is_some() || self.grabbing() {
            return false;
        }
        let entities = if !self.targets_group() {
            vec![row.entity.clone()]
        } else {
            self.marked.iter().cloned().collect()
        };
        self.last_offset = None;
        let mode = if self.targets_group() {
            self.pivot_mode
        } else {
            PivotMode::Fixed
        };
        let point = (mode == PivotMode::Fixed).then_some(pivot);
        self.pending = Some(Action::StartDrag(entities, name, point, mode));
        true
    }

    /// 只在总量变化时发预览；即使指针停住，松开也必须结束手势。
    fn sample_drag(&mut self, offset: [f32; 3], released: bool) {
        if released {
            self.last_offset = None;
            self.pending = Some(Action::Drag(offset, Some(true)));
        } else if self.last_offset != Some(offset) {
            self.last_offset = Some(offset);
            self.pending = Some(Action::Drag(offset, None));
        }
    }

    pub fn abort_input(&mut self) {
        self.gizmo.stop();
        self.drag = None;
        self.last_offset = None;
    }
    pub fn numeric_dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub fn cancel_drag(&mut self) {
        if self.gizmo.stop() || self.drag.take().is_some() {
            self.last_offset = None;
            self.pending = if matches!(
                self.pending,
                Some(Action::StartDrag(..) | Action::StartBoundary(_) | Action::StartCorner(_))
            ) {
                None
            } else {
                Some(Action::Drag([0.; 3], Some(false)))
            };
        }
    }
    pub fn focus_entity(&mut self, row: Option<TransformRow>) {
        self.open = true;
        self.refresh = false;
        self.error = None;
        self.warning = None;
        self.load(row);
    }
    pub fn load(&mut self, row: Option<TransformRow>) {
        self.gizmo.invalidate_frame();
        self.row = row;
        if let Some(row) = &self.row {
            self.position = row.position;
            self.rotation = [0.; 3];
            self.scale = [1.; 3];
        }
    }
    fn world_controls(
        &mut self,
        ui: &mut egui::Ui,
        selection_center: impl FnOnce(&Marked) -> anyhow::Result<[f32; 3]>,
        fixed_group: bool,
    ) {
        if self.grabbing() || self.drag.is_some() {
            ui.disable();
        }
        let old_len = self.marked.len();
        let mut follow = self.pivot_mode == PivotMode::SelectionCenter;
        let mut take_center = false;
        ui.horizontal_wrapped(|ui| {
            if let Some(row) = &self.row {
                let marked = self.marked.contains(&row.entity);
                if !fixed_group && ui.selectable_label(marked, "加入 / 移出当前项").clicked()
                {
                    if marked {
                        self.marked.remove(&row.entity);
                    } else {
                        self.marked.insert(row.entity.clone());
                        if self.marked.len() == 1 {
                            self.pivot = row.world_position;
                        }
                    }
                    if row.kind == "camera" {
                        self.marked_camera = if marked {
                            None
                        } else {
                            row.entity
                                .parse()
                                .ok()
                                .and_then(bevy_ecs::entity::Entity::try_from_bits)
                                .map(|id| (id, row.world_position))
                        };
                    }
                }
                if ui.button("以当前项为枢轴").clicked() {
                    self.pivot = row.world_position;
                    self.fix_pivot();
                    follow = false;
                }
            }
            if ui
                .add_enabled(
                    !self.marked.is_empty(),
                    egui::Button::new("以选集中心为枢轴"),
                )
                .on_hover_text("按世界原点取各轴范围中点。父子同选只算父级，点击后固定。")
                .clicked()
            {
                follow = false;
                take_center = true;
            }
            if !fixed_group && ui.button("清空选择").clicked() {
                self.marked.clear();
            }
        });
        let toggle = ui
            .add_enabled(
                !self.marked.is_empty(),
                egui::Checkbox::new(&mut follow, "跟随选集中心"),
            )
            .on_hover_text("增减选项、松开手柄或撤销后自动居中。拖动期间始终使用按下时的中心。");
        let changed = old_len != self.marked.len();
        if changed {
            self.marks_changed();
        }
        if self.marked.is_empty() {
            self.fix_pivot();
        } else if take_center || (follow && (changed || toggle.changed())) {
            let mode = if follow {
                PivotMode::SelectionCenter
            } else {
                PivotMode::Fixed
            };
            self.set_center(selection_center(&self.marked), mode);
            ui.ctx().request_repaint();
        } else if toggle.changed() {
            // 取消跟随后保留最后一次显示的坐标，不让手柄突然跳回第一个选项。
            self.fix_pivot();
        }
        if let Some(error) = &self.center_error {
            ui.colored_label(egui::Color32::LIGHT_RED, error);
        }
        let fixed = self.pivot_mode == PivotMode::Fixed;
        egui::Grid::new("world_batch").show(ui, |ui| {
            for label in ["轴", "平移 m", "枢轴 m", "旋转 °", "缩放 ×"] {
                ui.label(label);
            }
            ui.end_row();
            let scale = self.factors.get_or_insert([1.; 3]);
            for (i, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
                ui.label(axis);
                ui.add(egui::DragValue::new(&mut self.shift[i]).speed(0.01));
                ui.add_enabled(fixed, egui::DragValue::new(&mut self.pivot[i]).speed(0.01));
                for v in [&mut self.turn[i], &mut scale[i]] {
                    ui.add(egui::DragValue::new(v).speed(0.01));
                }
                ui.end_row();
            }
        });
        if ui
            .add_enabled(!self.marked.is_empty(), egui::Button::new("应用世界增量"))
            .clicked()
        {
            self.pending = Some(Action::World(
                self.marked.iter().cloned().collect(),
                rayweft_view::transforms::WorldEdit {
                    translation: Some(self.shift),
                    pivot: fixed.then_some(self.pivot),
                    rotate_deg: Some(self.turn),
                    scale_by: self.factors,
                },
                self.pivot_mode,
            ));
            self.shift = [0.; 3];
            self.turn = [0.; 3];
            self.factors = None;
        }
    }

    /// 手柄和光域网的变化也需要唤醒独立的主视口。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        selection_center: impl FnOnce(&Marked) -> anyhow::Result<[f32; 3]>,
    ) -> bool {
        self.show_properties(ui, None, selection_center)
    }

    fn show_properties(
        &mut self,
        ui: &mut egui::Ui,
        tree_editor: Option<&Editor>,
        selection_center: impl FnOnce(&Marked) -> anyhow::Result<[f32; 3]>,
    ) -> bool {
        // 固定副本只向主面板借用裁剪候选，绝不借用主选、手柄或待提交操作。
        let pinned = tree_editor.is_some();
        if !pinned {
            self.pin_buttons(ui);
        }
        let previous_selection = (self.marked.len(), self.pivot, self.pivot_mode);
        let mut mode_changed = false;
        let mut details_changed = false;
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(error) = &self.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, error);
                }
                if let Some(warning) = &self.warning {
                    ui.colored_label(egui::Color32::YELLOW, warning);
                }
                if let Some(row) = &self.row {
                    let kind = match row.kind {
                        "light" => "灯光",
                        "camera" => "相机",
                        "group" => "组合",
                        "clip" => "裁剪框",
                        _ => "网格",
                    };
                    let name = row.name.as_deref().unwrap_or("");
                    ui.strong(format!("{kind} · {name}  #{}", row.entity));
                    if let Some(clip) = &mut self.clip
                        && row.kind == "clip"
                    {
                        if !pinned {
                            ui.small("拖圆点移面，拖方点调棱，拖菱形等比调角。Esc 或右键取消。");
                            if !self.marked.is_empty() && !self.marked.contains(&row.entity) {
                                ui.small(
                                    "手柄只操作当前框，多选保留给过滤。将框加入多选可一起变换。",
                                );
                            }
                        }
                        let candidates = tree_editor.map_or(&self.marked, |editor| &editor.marked);
                        details_changed |=
                            clip.show(ui, &row.entity, candidates, &mut self.pending, !pinned);
                    }
                    if let Some(lamp) = &mut self.lamp
                        && row.kind == "light"
                    {
                        details_changed = lamp.show(
                            ui,
                            &row.entity,
                            &mut self.pending,
                            (!pinned).then_some(&mut self.marker_view),
                        );
                    }
                } else {
                    ui.weak("请从实体树或视口选取可编辑的对象。");
                }
                ui.heading("变换修改器");
                if !pinned {
                    mode_changed = self.gizmo.controls(ui, self.drag.is_some());
                    self.scrub_controls(ui);
                }
                if !pinned || self.marked.len() > 1 {
                    let title = if pinned {
                        "绑定组世界变换"
                    } else {
                        "世界多选"
                    };
                    egui::CollapsingHeader::new(format!("{title} · {} 项", self.marked.len()))
                        .id_salt("world_selection")
                        .default_open(pinned)
                        .show(ui, |ui| self.world_controls(ui, selection_center, pinned));
                }
                ui.separator();
                if let Some(row) = &self.row {
                    egui::Grid::new("pose_fields").show(ui, |ui| {
                        for label in ["轴", "位置 m", "旋转 +°", "缩放 ×"] {
                            ui.label(label);
                        }
                        ui.end_row();
                        for (i, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
                            ui.label(axis);
                            ui.add(
                                egui::DragValue::new(&mut self.position[i])
                                    .speed(0.01)
                                    .max_decimals(6),
                            );
                            ui.add(egui::DragValue::new(&mut self.rotation[i]).speed(0.5));
                            ui.add(egui::DragValue::new(&mut self.scale[i]).speed(0.01));
                            ui.end_row();
                        }
                    });
                    ui.weak("位置为局部坐标；绕父轴 XYZ 依次旋转，沿本地轴缩放。");
                    ui.weak(format!(
                        "世界位置  {:.3} / {:.3} / {:.3}",
                        row.world_position[0], row.world_position[1], row.world_position[2]
                    ));
                    ui.horizontal_wrapped(|ui| {
                        if (!pinned || self.marked.len() > 1) && ui.button("设为待用父级").clicked()
                        {
                            self.target = Some((
                                row.entity.clone(),
                                row.name.clone().unwrap_or_else(|| row.entity.clone()),
                            ));
                        }
                        if let Some((id, label)) = &self.target
                            && ui
                                .add_enabled(
                                    id != &row.entity && row.parent.as_ref() != Some(id),
                                    egui::Button::new(format!("挂到 {label}")),
                                )
                                .clicked()
                        {
                            self.pending =
                                Some(Action::Reparent(row.entity.clone(), Some(id.clone())));
                        }
                        if ui
                            .add_enabled(row.parent.is_some(), egui::Button::new("移至根级"))
                            .clicked()
                        {
                            self.pending = Some(Action::Reparent(row.entity.clone(), None));
                        }
                    });
                    ui.horizontal(|ui| {
                        let apply = ui.add_enabled(
                            self.position != row.position
                                || self.rotation != [0.; 3]
                                || self.scale != [1.; 3],
                            egui::Button::new("应用变换"),
                        );
                        if apply.clicked() {
                            self.pending = Some(Action::Apply(
                                row.entity.clone(),
                                rayweft_view::transforms::PoseEdit {
                                    position: (self.position != row.position)
                                        .then_some(self.position),
                                    rotate_deg: (self.rotation != [0.; 3]).then_some(self.rotation),
                                    scale_by: (self.scale != [1.; 3]).then_some(self.scale),
                                },
                            ));
                        }
                    });
                }
                self.modifiers.show(
                    ui,
                    self.row.as_ref().map(|r| r.entity.as_str()),
                    &mut self.pending,
                );
                // 撤销新建后可能没有当前行。历史是文档的操作，始终保留入口。
                ui.horizontal(|ui| {
                    if ui.button("撤销").clicked() {
                        self.pending = Some(Action::History(false));
                    }
                    let redo = ui.button("重做");
                    if redo.clicked() {
                        self.pending = Some(Action::History(true));
                    }
                });
            });
        self.poll_scrub(&ctx);
        let selection_changed =
            previous_selection != (self.marked.len(), self.pivot, self.pivot_mode);
        if selection_changed {
            self.gizmo.invalidate_frame();
            ctx.request_repaint();
        }
        self.pending.is_some() || details_changed || mode_changed || selection_changed
    }
}

#[cfg(test)]
#[path = "../tests/unit/transform_panel.rs"]
mod tests;
