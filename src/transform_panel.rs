//! 检查器只保留当前实体的属性快照与编辑草稿。
mod gizmo;
mod lights;
mod modifiers;
use crate::input::{Scope,Binding,Trigger,Gesture,key,mouse};
pub(crate) const HANDLE:Scope=Scope::region("transform.handle","变换手柄");
pub(crate) const GRAB:Scope=Scope::region("transform.grab","手柄拖动中");
pub(crate) const NUMERIC:Scope=Scope::region("properties.drag","属性数值拖动");
pub(crate) fn register_inputs(ctx:&cordis::Context,bus:&std::sync::Arc<cordis_commands::Commands>)->anyhow::Result<()> {
    use winit::{event::MouseButton as M,keyboard::KeyCode as K};
    Binding::state("拖动变换手柄",HANDLE,Trigger::Drag,[mouse(M::Left)],Gesture::Start).mount(ctx,bus,"handle_drag")?;
    Binding::state("取消手柄变换",GRAB,Trigger::Press,[key(K::Escape),mouse(M::Right)],Gesture::Cancel).mount(ctx,bus,"handle_cancel")?;
    Binding::on("还原拖动前的数值",NUMERIC,Trigger::Press,[key(K::Escape)],|a:&mut crate::App,_|{
        if let Some(p)=a.view.as_mut().and_then(|v|v.panel.as_mut()){p.transform.cancel_drag();}Ok(())
    }).mount(ctx,bus,"numeric_cancel")
}
pub use modifiers::Edit as ModifierEdit;
use rayweft_view::trace::TransformRow;
pub enum Action {
    StartDrag(Vec<String>, String, Option<[f32; 3]>),
    RemoteStart(Vec<String>, String, Option<[f32; 3]>),
    RemoteSample(String, Option<[f32; 3]>, Option<bool>),
    Drag([f32; 3], Option<bool>),
    World(Vec<String>, rayweft_view::transforms::WorldEdit),
    Reparent(String, Option<String>),
    Apply(String, rayweft_view::transforms::PoseEdit),
    History(bool),
    Modifier(String, ModifierEdit),
    Light(String, rayweft_view::transforms::lights::Edit),
    Playback(rayweft_view::transforms::modifiers::Transport),
    Group(String, Option<String>),
    Rename(String, String),
    Delete(String),
}
#[derive(Default)]
pub struct Editor {
    gizmo: gizmo::Gizmo,
    modifiers: modifiers::Controls,
    lamp: Option<lights::Controls>,
    pub deferred_cancel: bool,
    drag: Option<(usize, f32)>,
    last_offset: Option<[f32; 3]>,
    #[cfg(test)]
    drag_rect: Option<egui::Rect>,
    marked: std::collections::BTreeSet<String>,
    shift: [f32; 3],
    pivot: [f32; 3],
    turn: [f32; 3],
    factors: Option<[f32; 3]>,
    #[cfg(test)]
    apply_rect: Option<egui::Rect>,
    #[cfg(test)]
    redo_rect: Option<egui::Rect>,
    pub open: bool,
    pub refresh: bool,
    pub pending: Option<Action>,
    target: Option<(String, String)>,
    pub error: Option<String>,
    row: Option<TransformRow>,
    position: [f32; 3],
    rotation: [f32; 3],
    scale: [f32; 3],
}
impl Editor {
    pub fn sync_modifiers(
        &mut self,
        api: &rayweft_view::transforms::modifiers::Modifiers,
        w: &bevy_ecs::world::World,
        id: Option<bevy_ecs::entity::Entity>,
    ) {
        // 预览只移动世界姿态，避免逐帧重载局部输入框，保留未提交的旋转和缩放草稿。
        if let (Some(row), Some(id)) = (&mut self.row, id)
            && row.entity.parse::<u64>().ok() == Some(id.to_bits())
            && let Some(node) = w.get::<rayweft_view::scene::Node>(id)
        {
            row.world_position = node.global.w_axis.truncate().to_array();
        }
        lights::Controls::sync(&mut self.lamp, w, id);
        self.modifiers.sync(api, w, id);
    }
    /// 撤销创建时清除引用该实体的草稿，保留其余多选。
    pub fn forget(&mut self, id: bevy_ecs::entity::Entity) {
        let handle = id.to_bits().to_string();
        self.marked.remove(&handle);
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
    pub fn abort_input(&mut self) {
        self.gizmo.stop();
        self.drag = None;
        self.last_offset = None;
    }
    pub fn numeric_dragging(&self)->bool{self.drag.is_some()}
    pub fn cancel_drag(&mut self) {
        if self.gizmo.stop() || self.drag.take().is_some() {
            self.last_offset = None;
            self.pending = if matches!(self.pending, Some(Action::StartDrag(..))) {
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
        self.load(row);
    }
    pub fn load(&mut self, row: Option<TransformRow>) {
        self.row = row;
        if let Some(row) = &self.row {
            self.position = row.position;
            self.rotation = [0.; 3];
            self.scale = [1.; 3];
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(row) = &self.row {
                    let kind = match row.kind {
                        "light" => "灯光",
                        "camera" => "相机",
                        "group" => "组合",
                        _ => "网格",
                    };
                    let name = row.name.as_deref().unwrap_or("");
                    ui.strong(format!("{kind} · {name}  #{}", row.entity));
                    if let Some(lamp) = &mut self.lamp
                        && row.kind == "light"
                    {
                        lamp.show(ui, &row.entity, &mut self.pending);
                    }
                } else {
                    ui.weak("请从实体树或视口选取可编辑的对象。");
                }
                ui.heading("变换修改器");
                self.gizmo.controls(ui);
                if let Some(row) = &self.row {
                    ui.horizontal(|ui| {
                        ui.label(if self.marked.is_empty() {
                            "拖动当前"
                        } else {
                            "拖动多选"
                        });
                        for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
                            let r = ui
                                .add(
                                    egui::Button::new(format!("↔ {label}"))
                                        .sense(egui::Sense::drag()),
                                )
                                .on_hover_text("沿世界轴左右拖动，1 点 = 1 cm；松开提交");
                            #[cfg(test)]
                            if axis == 0 {
                                self.drag_rect = Some(r.rect);
                            }
                            if r.drag_started()
                                && let Some(origin) = ctx.input(|i| i.pointer.press_origin())
                            {
                                let ids = if self.marked.is_empty() {
                                    vec![row.entity.clone()]
                                } else {
                                    self.marked.iter().cloned().collect()
                                };
                                self.last_offset = None;
                                self.drag = Some((axis, origin.x));
                                self.pending = Some(Action::StartDrag(
                                    ids,
                                    ["x", "y", "z"][axis].into(),
                                    None,
                                ));
                            }
                        }
                    });
                }
                ui.collapsing(format!("世界多选 · {} 项", self.marked.len()), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(row) = &self.row {
                            if ui.button("加入 / 移出当前项").clicked()
                                && !self.marked.remove(&row.entity)
                            {
                                self.marked.insert(row.entity.clone());
                                if self.marked.len() == 1 {
                                    self.pivot = row.world_position;
                                }
                            }
                            if ui.button("以当前项为枢轴").clicked() {
                                self.pivot = row.world_position;
                            }
                        }
                        if ui.button("清空选择").clicked() {
                            self.marked.clear();
                        }
                    });
                    egui::Grid::new("world_batch").show(ui, |ui| {
                        for label in ["轴", "平移 m", "枢轴 m", "旋转 °", "缩放 ×"] {
                            ui.label(label);
                        }
                        ui.end_row();
                        let scale = self.factors.get_or_insert([1.; 3]);
                        for (i, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
                            ui.label(axis);
                            for v in [
                                &mut self.shift[i],
                                &mut self.pivot[i],
                                &mut self.turn[i],
                                &mut scale[i],
                            ] {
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
                                pivot: Some(self.pivot),
                                rotate_deg: Some(self.turn),
                                scale_by: self.factors,
                            },
                        ));
                        self.shift = [0.; 3];
                        self.turn = [0.; 3];
                        self.factors = None;
                    }
                });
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
                        if ui.button("设为待用父级").clicked() {
                            self.target = Some((
                                row.entity.clone(),
                                row.name.clone().unwrap_or_else(|| row.entity.clone()),
                            ));
                        }
                        if let Some((id, label)) = &self.target {
                            if ui
                                .add_enabled(
                                    id != &row.entity && row.parent.as_ref() != Some(id),
                                    egui::Button::new(format!("挂到 {label}")),
                                )
                                .clicked()
                            {
                                self.pending =
                                    Some(Action::Reparent(row.entity.clone(), Some(id.clone())));
                            }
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
                        #[cfg(test)]
                        {
                            self.apply_rect = Some(apply.rect);
                        }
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
                    #[cfg(test)]
                    {
                        self.redo_rect = Some(redo.rect);
                    }
                    if redo.clicked() {
                        self.pending = Some(Action::History(true));
                    }
                });
                if let Some(error) = &self.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, error);
                }
            });
        if let Some((axis, start)) = self.drag {
            let (cancel, pos, released) = ctx.input(|i| {
                (
                    !i.focused,
                    i.pointer.interact_pos(),
                    i.pointer.primary_released(),
                )
            });
            if cancel || !self.open || pos.is_none() {
                self.cancel_drag();
            } else if !matches!(self.pending, Some(Action::StartDrag(..))) {
                let mut offset = [0.; 3];
                offset[axis] = (pos.unwrap().x - start) * 0.01;
                if released || !ctx.input(|i| i.pointer.primary_down()) {
                    self.drag = None;
                    self.pending = Some(Action::Drag(offset, Some(true)));
                } else if self.last_offset != Some(offset) {
                    self.last_offset = Some(offset);
                    self.pending = Some(Action::Drag(offset, None));
                }
            }
        }
        // 主视口消费事务后显式通知属性窗，不能在等待期间自旋。
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sampling_preserves_numeric_draft() -> anyhow::Result<()> {
        use rayweft_view::transforms::{Transforms, modifiers::Modifiers};
        let mut w = bevy_ecs::world::World::new();
        let id = Transforms.group(&mut w, None, "书房")?;
        let mut editor = Editor::default();
        editor.load(Transforms.transform_row(&w, id));
        editor.rotation = [0., 45., 0.];
        editor.scale = [1., 2., 1.];
        w.get_mut::<rayweft_view::scene::Node>(id).unwrap().global =
            glam::Mat4::from_translation(glam::Vec3::Y);
        editor.sync_modifiers(&Modifiers::default(), &w, Some(id));
        assert_eq!(editor.row.unwrap().world_position, [0., 1., 0.]);
        assert_eq!(editor.rotation, [0., 45., 0.]);
        assert_eq!(editor.scale, [1., 2., 1.]);
        Ok(())
    }

    #[test]
    fn empty_selection_redoes_after_forgetting_a_light() {
        use bevy_ecs::world::World;
        let id = World::new().spawn_empty().id();
        let key = id.to_bits().to_string();
        let mut editor = Editor {
            open: true,
            marked: [key.clone(), "other".into()].into(),
            target: Some((key.clone(), "配光灯".into())),
            ..Default::default()
        };
        editor.load(Some(TransformRow {
            parent: None,
            entity: key,
            name: None,
            kind: "light",
            position: [0.; 3],
            world_position: [0.; 3],
            local_matrix: glam::Mat4::IDENTITY.to_cols_array(),
        }));
        editor.forget(id);
        assert!(editor.row.is_none() && editor.target.is_none());
        assert_eq!(editor.marked, ["other".into()].into());
        let ctx = egui::Context::default();
        let frame = |editor: &mut Editor, events| {
            let _ = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |root| editor.show(root),
            );
        };
        frame(&mut editor, vec![]);
        frame(&mut editor, vec![]);
        let pos = editor.redo_rect.unwrap().center();
        for pressed in [true, false] {
            frame(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(matches!(editor.pending, Some(Action::History(true))));
    }
    #[test]
    fn numeric_panel_emits_only_on_apply() {
        let mut editor = Editor {
            open: true,
            ..Default::default()
        };
        editor.load(Some(TransformRow {
            parent: None,
            entity: "41".into(),
            name: None,
            kind: "light",
            position: [0.; 3],
            world_position: [0.; 3],
            local_matrix: glam::Mat4::IDENTITY.to_cols_array(),
        }));
        editor.position = [1., 2., 3.];
        let ctx = egui::Context::default();
        let frame = |editor: &mut Editor, events| {
            let _ = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |root| editor.show(root),
            );
        };
        frame(&mut editor, vec![]);
        frame(&mut editor, vec![]);
        assert!(editor.pending.is_none());
        let pos = editor.apply_rect.unwrap().center();
        for pressed in [true, false] {
            frame(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        let Some(Action::Apply(entity, position)) = editor.pending.take() else {
            panic!("未生成位置命令")
        };
        assert_eq!(entity, "41");
        assert_eq!(position.position, Some([1., 2., 3.]));
        let start = editor.drag_rect.unwrap().center();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        frame(
            &mut editor,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        frame(
            &mut editor,
            vec![egui::Event::PointerMoved(start + egui::vec2(20., 0.))],
        );
        assert!(matches!(editor.pending.take(),Some(Action::StartDrag(ids,_,None)) if ids==["41"]));
        let end = start + egui::vec2(50., 0.);
        frame(&mut editor, vec![egui::Event::PointerMoved(end)]);
        assert!(matches!(
            editor.pending.take(),
            Some(Action::Drag([0.5, 0., 0.], None))
        ));
        frame(&mut editor, vec![button(end, false)]);
        assert!(matches!(
            editor.pending.take(),
            Some(Action::Drag([0.5, 0., 0.], Some(true)))
        ));
    }
}
