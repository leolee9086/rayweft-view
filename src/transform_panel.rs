//! UI 仅缓存可见页和输入草稿。提交在视口线程复用自动化命令，绝不在绘制中修改场景。
mod gizmo;
use rayweft_view::trace::TransformRow;
pub enum Action {
    StartDrag(Vec<String>, String),
    RemoteStart(Vec<String>, String),
    RemoteSample(String, Option<[f32; 3]>, Option<bool>),
    Drag([f32; 3], Option<bool>),
    World(Vec<String>, rayweft_view::transforms::WorldEdit),
    Reparent(String, Option<String>),
    Apply(String, rayweft_view::transforms::PoseEdit),
    History(bool),
}
#[derive(Default)]
pub struct Editor {
    gizmo: gizmo::Gizmo,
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
    pub open: bool,
    pub refresh: bool,
    pub offset: usize,
    pub pending: Option<Action>,
    target: Option<(String, String)>,
    pub error: Option<String>,
    rows: Vec<TransformRow>,
    selected: usize,
    position: [f32; 3],
    rotation: [f32; 3],
    scale: [f32; 3],
}
impl Editor {
    pub fn abort_input(&mut self) {
        self.gizmo.stop();
        self.drag = None;
        self.last_offset = None;
    }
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
    pub fn focus_entity(&mut self, index: usize, rows: Vec<TransformRow>) {
        self.open = true;
        self.refresh = false;
        self.offset = index / 128 * 128;
        self.selected = index % 128;
        self.marked.clear();
        self.error = None;
        self.load(rows);
    }
    pub fn load(&mut self, rows: Vec<TransformRow>) {
        self.rows = rows;
        self.selected = self
            .selected
            .min(self.rows.len().min(128).saturating_sub(1));
        if let Some(row) = self.rows.get(self.selected) {
            self.position = row.position;
            self.rotation = [0.; 3];
            self.scale = [1.; 3];
        }
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        egui::Window::new("实体变换")
            .open(&mut self.open)
            .default_pos([16., 74.])
            .default_width(306.)
            .show(ctx, |ui| {
                ui.small("场景拖动：箭头沿轴 · 色块沿面 · 白心自由移 · Esc 取消");
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.offset > 0, egui::Button::new("上一页"))
                        .clicked()
                    {
                        self.offset = self.offset.saturating_sub(128);
                        self.selected = 0;
                        self.refresh = true;
                    }
                    ui.label(format!("第 {} 页", self.offset / 128 + 1));
                    if ui
                        .add_enabled(self.rows.len() > 128, egui::Button::new("下一页"))
                        .clicked()
                    {
                        self.offset += 128;
                        self.selected = 0;
                        self.refresh = true;
                    }
                    if ui.button("刷新").clicked() {
                        self.refresh = true;
                    }
                });
                egui::ScrollArea::vertical()
                    .max_height(180.)
                    .show(ui, |ui| {
                        for (i, row) in self.rows.iter().take(128).enumerate() {
                            let kind = match row.kind {
                                "light" => "灯光",
                                "camera" => "相机",
                                "group" => "组合",
                                _ => "网格",
                            };
                            let name = row.name.as_deref().unwrap_or("");
                            if ui
                                .selectable_label(
                                    i == self.selected,
                                    format!(
                                        "{}{} · {}  {}",
                                        if self.marked.contains(&row.entity) {
                                            "✓ "
                                        } else {
                                            ""
                                        },
                                        self.offset + i + 1,
                                        kind,
                                        name
                                    ),
                                )
                                .clicked()
                            {
                                self.selected = i;
                                self.position = row.position;
                                self.rotation = [0.; 3];
                                self.scale = [1.; 3];
                            }
                        }
                    });
                if let Some(row) = self.rows.get(self.selected) {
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
                                .on_hover_text("沿世界轴左右拖动，1 点 = 1 cm；松开提交，Esc 还原");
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
                                self.pending =
                                    Some(Action::StartDrag(ids, ["x", "y", "z"][axis].into()));
                            }
                        }
                    });
                }
                ui.collapsing(format!("世界多选 · {} 项", self.marked.len()), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(row) = self.rows.get(self.selected) {
                            if ui.button("加入 / 移出当前项").clicked()
                                && !self.marked.remove(&row.entity)
                            {
                                self.marked.insert(row.entity.clone());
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
                if let Some(row) = self.rows.get(self.selected) {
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
                        if ui.button("撤销").clicked() {
                            self.pending = Some(Action::History(false));
                        }
                        if ui.button("重做").clicked() {
                            self.pending = Some(Action::History(true));
                        }
                    });
                } else {
                    ui.label("等待光追就绪或载入带原生网格、灯具的场景");
                }
                if let Some(error) = &self.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, error);
                }
            });
        if let Some((axis, start)) = self.drag {
            let (cancel, pos, released) = ctx.input(|i| {
                (
                    !i.focused || i.key_pressed(egui::Key::Escape),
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
        if self.refresh || self.pending.is_some() {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_panel_emits_only_on_apply() {
        let mut editor = Editor {
            open: true,
            ..Default::default()
        };
        editor.load(vec![TransformRow {
            parent: None,
            entity: "41".into(),
            name: None,
            kind: "light",
            position: [0.; 3],
            world_position: [0.; 3],
            local_matrix: glam::Mat4::IDENTITY.to_cols_array(),
        }]);
        editor.position = [1., 2., 3.];
        let ctx = egui::Context::default();
        let frame = |editor: &mut Editor, events| {
            let _ = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |root| editor.show(root.ctx()),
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
        assert!(matches!(editor.pending.take(),Some(Action::StartDrag(ids,_)) if ids==["41"]));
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
