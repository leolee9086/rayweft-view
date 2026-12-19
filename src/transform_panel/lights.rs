//! 面板只保留文档快照。每次控件改值立即交给实体事务，拖动期间共用一次撤销。
use super::Action;
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};
use rayweft_view::{
    light_rig::Distribution,
    transforms::{
        lights::{Adjustment, Edit, Kind, Patch, Snapshot, Values},
        operation::Target,
    },
};

pub(super) struct Controls {
    id: (WorldId, Entity),
    kind: Kind,
    saved: Values,
    adjustment: Option<Adjustment>,
    pub(super) drawing: Option<(glam::Mat4, Distribution)>,
    pub(super) show_web: bool,
}

impl Controls {
    /// 返回灯光控件是否需要重绘。只有位姿改变时，视口更新光域网即可。
    pub(super) fn sync(slot: &mut Option<Self>, w: &World, selected: Option<Entity>) -> bool {
        let Some((id, lamp, node)) = selected.and_then(|id| {
            Some((
                id,
                Snapshot::read(w, id)?,
                w.get::<rayweft_view::scene::Node>(id)?,
            ))
        }) else {
            return slot.take().is_some();
        };
        let target = (w.id(), id);
        let changed = slot
            .as_ref()
            .is_none_or(|old| old.id != target || old.saved != lamp.values);
        if slot.as_ref().is_none_or(|old| old.id != target) {
            *slot = Some(Self {
                id: target,
                kind: lamp.kind,
                saved: lamp.values,
                adjustment: None,
                drawing: None,
                show_web: true,
            });
        }
        let c = slot.as_mut().unwrap();
        c.saved = lamp.values;
        c.drawing = rayweft_view::trace::light_frame(node.global)
            .ok()
            .map(|pose| (pose, w.get::<Distribution>(id).cloned().unwrap_or_default()));
        changed
    }
    pub(super) fn color(&self) -> egui::Color32 {
        if !self.saved.enabled || self.saved.intensity == 0. {
            return egui::Color32::GRAY;
        }
        let rgb = self.saved.emission_color();
        let peak = rgb.into_iter().fold(0.001, f32::max);
        let [r, g, b] = rgb.map(|c| 0.09 + 0.91 * c / peak);
        egui::Rgba::from_rgb(r, g, b).into()
    }
    fn change(&self, d: Values) -> Patch {
        let s = self.saved;
        Patch {
            intensity: (d.intensity != s.intensity).then_some(d.intensity),
            enabled: (d.enabled != s.enabled).then_some(d.enabled),
            color: (d.kelvin.is_none() && (s.kelvin.is_some() || d.color != s.color))
                .then_some(d.color),
            kelvin: d.kelvin.filter(|_| d.kelvin != s.kelvin),
            cast_shadow: (d.cast_shadow != s.cast_shadow).then_some(d.cast_shadow),
            radius: d.radius.filter(|_| d.radius != s.radius),
            range: d.range.filter(|_| d.range != s.range),
            angular_diameter: d
                .angular_diameter
                .filter(|_| d.angular_diameter != s.angular_diameter),
        }
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui, handle: &str, pending: &mut Option<Action>) {
        if handle.parse::<u64>().ok() != Some(self.id.1.to_bits()) {
            return;
        }
        let (world, entity) = self.id;
        let action = |edit: Edit| Action::Operation(edit.on(Target::Local(world, entity)));
        ui.push_id(self.id, |ui| {
            let (pressed, down, focused) = ui.input(|i| {
                (
                    i.pointer.primary_pressed(),
                    i.pointer.primary_down(),
                    i.focused,
                )
            });
            if pressed || !focused {
                self.adjustment = None;
            }
            let mut value = self.saved;
            let d = &mut value;
            let name = match self.kind {
                Kind::Directional => "方向光",
                Kind::Point => "点光源",
                Kind::Spot => "聚光灯",
                Kind::Rect => "矩形灯",
                Kind::Photometric => "IES 配光灯",
            };
            ui.heading(format!("灯光 · {name}"));
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut d.enabled, "开灯");
                ui.checkbox(&mut d.cast_shadow, "投射阴影");
                if self.kind == Kind::Photometric {
                    ui.checkbox(&mut self.show_web, "显示光域网")
                        .on_hover_text("线框半径按各方向的光强归一化，表示配光形状，不是照明距离");
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(if self.kind == Kind::Photometric {
                    "强度倍率"
                } else if self.kind == Kind::Directional {
                    "照度"
                } else {
                    "强度"
                });
                let speed = (d.intensity * 0.01).max(0.01);
                ui.add(
                    egui::DragValue::new(&mut d.intensity)
                        .range(0.0..=f32::MAX)
                        .speed(speed)
                        .suffix(format!(" {}", self.kind.unit())),
                );
                for (label, stops) in [("−1 档", -1.0), ("+1 档", 1.0)] {
                    if ui
                        .small_button(label)
                        .on_hover_text("立即减半或加倍，只改灯光强度，可撤销")
                        .clicked()
                    {
                        *pending = Some(action(Edit::Exposure { stops }));
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("光色");
                if ui.selectable_label(d.kelvin.is_none(), "颜色").clicked() {
                    d.kelvin = None;
                }
                if ui.selectable_label(d.kelvin.is_some(), "色温").clicked() {
                    d.kelvin.get_or_insert(4000.);
                }
                if d.kelvin.is_none() {
                    // egui 即使没有输入，也会把 RGB 经 HSV 往返一次。浮点尾差
                    // 不能算作用户调色，否则仅重绘窗口就会污染历史。
                    let mut color = d.color;
                    if ui.color_edit_button_rgb(&mut color).changed() {
                        d.color = color;
                    }
                } else {
                    let [r, g, b] = d.emission_color();
                    let s = r.max(g).max(b);
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(30., 16.), egui::Sense::hover());
                    ui.painter().rect_filled(
                        rect,
                        3.,
                        egui::Color32::from(egui::Rgba::from_rgb(r / s, g / s, b / s)),
                    );
                }
            });
            if let Some(k) = &mut d.kelvin {
                ui.add(
                    egui::Slider::new(k, 1000.0..=15000.0)
                        // 只对交互输入取步进，不把脚本给的 4321 K 在重绘时改成 4320 K。
                        .clamping(egui::SliderClamping::Edits)
                        .step_by(10.)
                        .suffix(" K"),
                );
            }
            ui.horizontal_wrapped(|ui| {
                for (title, temp) in [
                    ("暖白 2700 K", 2700.),
                    ("中性 4000 K", 4000.),
                    ("日光 6500 K", 6500.),
                ] {
                    if ui.selectable_label(d.kelvin == Some(temp), title).clicked() {
                        d.kelvin = Some(temp);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if let Some(r) = &mut d.radius {
                    ui.label("半径");
                    ui.add(
                        egui::DragValue::new(r)
                            .speed(0.005)
                            .range(0.0..=f32::MAX)
                            .suffix(" m"),
                    );
                }
                if let Some(r) = &mut d.range {
                    ui.label("范围");
                    ui.add(
                        egui::DragValue::new(r)
                            .speed(0.1)
                            .range(0.0..=f32::MAX)
                            .suffix(" m"),
                    )
                    .on_hover_text("0 表示距离不限");
                }
                if let Some(r) = &mut d.angular_diameter {
                    ui.label("角直径");
                    ui.add(
                        egui::DragValue::new(r)
                            .speed(0.01)
                            .range(0.0..=180.)
                            .suffix("°"),
                    );
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("还原初始").clicked() {
                    *pending = Some(action(Edit::Reset));
                }
                if ui.button("撤销").clicked() {
                    *pending = Some(Action::History(false));
                }
                if ui.button("重做").clicked() {
                    *pending = Some(Action::History(true));
                }
            });
            // 只从本帧控件改动生成差量。回读的是已提交值，失败后不会循环重发。
            if *d != self.saved && pending.is_none() {
                let patch = self.change(*d);
                let target = Target::Local(world, entity);
                let op = if down || self.adjustment.is_some() {
                    self.adjustment
                        .get_or_insert_with(Adjustment::default)
                        .set(target, patch)
                } else {
                    Edit::Set(patch).on(target)
                };
                *pending = Some(Action::Operation(op));
            }
            if !down || !focused {
                self.adjustment = None;
            }
            ui.weak("调节立即生效，拖动一次可一步撤销。实际照明请看光追画面。");
            ui.separator();
        });
    }
}
