//! 属性面板持有当前框的边界草稿；数值输入或拖动即时提交，松手、失焦或外部改动即回读文档。
mod targets;
use super::{Action, Marked};
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};
use rayweft_view::{
    clipping::ClipVolume,
    transforms::{
        LiveGesture,
        clip_edit::{Edit, Targets},
        clips::{Clip, clip},
        operation::{Operation, Target},
    },
};

pub(super) struct Controls {
    world: WorldId,
    id: Entity,
    saved: Clip,
    lists: targets::Lists,
    enabled: [[bool; 3]; 2],
    values: [[f32; 3]; 2],
    gesture: Option<LiveGesture>,
    sent: Option<Clip>,
    error: Option<String>,
}

fn live_action(world: WorldId, id: Entity, after: Clip, gesture: LiveGesture) -> Action {
    Action::Operation(Operation::new(
        Target::Local(world, id),
        move |api, w, id, publish| {
            let update = api
                .configure_clip_live(w, id, after, &gesture, |w, change| publish(w, change))?
                .unwrap_or_default();
            Ok(update)
        },
    ))
}

impl Controls {
    fn reset(&mut self) {
        let (lo, hi) = self.saved.shape.bounds();
        self.enabled = [lo, hi].map(|side| side.map(|v| v.is_some()));
        self.values = [
            std::array::from_fn(|i| lo[i].unwrap_or_else(|| hi[i].unwrap_or(0.) - 1.)),
            std::array::from_fn(|i| hi[i].unwrap_or_else(|| lo[i].unwrap_or(0.) + 1.)),
        ];
    }

    pub(super) fn sync(slot: &mut Option<Self>, w: &World, selected: Option<Entity>) -> bool {
        let Some((id, config)) = selected.and_then(|id| clip(w, id).map(|c| (id, c))) else {
            return slot.take().is_some();
        };
        if let Some(s) = slot
            && s.world == w.id()
            && s.id == id
        {
            let shape_changed = s.saved.shape != config.shape;
            if !shape_changed
                && s.saved.enabled == config.enabled
                && std::sync::Arc::ptr_eq(&s.saved.filter, &config.filter)
            {
                return false;
            }
            // 自己刚提交的边界保持手势；撤销、其他窗口或脚本的改动立即结束手势并回读。
            let ours = s.sent.as_ref() == Some(config);
            if ours {
                s.sent = None;
            } else {
                s.gesture = None;
            }
            if !std::sync::Arc::ptr_eq(&s.saved.filter, &config.filter) {
                s.lists.sync(&config.filter);
            }
            s.saved = config.clone();
            if shape_changed || !ours {
                s.error = None;
                s.reset();
            }
            return true;
        }
        let mut s = Self {
            world: w.id(),
            id,
            saved: config.clone(),
            lists: targets::Lists::default(),
            enabled: [[false; 3]; 2],
            values: [[0.; 3]; 2],
            gesture: None,
            sent: None,
            error: None,
        };
        s.reset();
        s.lists.sync(&config.filter);
        *slot = Some(s);
        true
    }

    fn change(&self, edit: Edit) -> Action {
        Action::Operation(edit.on(Target::Local(self.world, self.id)))
    }

    /// 结束边界手势并把草稿还原为已提交配置。
    pub(super) fn end_gesture(&mut self) {
        self.gesture = None;
        self.sent = None;
        self.reset();
    }

    fn bounds(&mut self, ui: &mut egui::Ui, pending: &mut Option<Action>) {
        ui.weak("局部边界（米） · 取消勾选可打开该面");
        let mut changed = false;
        let mut started = false;
        let mut held = false;
        egui::Grid::new("clip_faces")
            .spacing([5., 4.])
            .show(ui, |ui| {
                for label in ["轴", "下界", "上界"] {
                    ui.label(label);
                }
                ui.end_row();
                for (i, label) in ["X", "Y", "Z"].into_iter().enumerate() {
                    ui.label(label);
                    for side in 0..2 {
                        ui.horizontal(|ui| {
                            let enabled = &mut self.enabled[side][i];
                            let face = ui.checkbox(enabled, "");
                            let value = ui.add_enabled(
                                *enabled,
                                egui::DragValue::new(&mut self.values[side][i])
                                    .speed(0.01)
                                    .max_decimals(6),
                            );
                            for response in [&face, &value] {
                                changed |= response.changed();
                                started |= response.drag_started() || response.gained_focus();
                                held |= response.has_focus()
                                    || response.dragged()
                                    || response.is_pointer_button_down_on();
                            }
                        });
                    }
                    ui.end_row();
                }
            });
        fn edge(enabled: &[[bool; 3]; 2], values: &[[f32; 3]; 2], side: usize) -> [Option<f32>; 3] {
            std::array::from_fn(|i| enabled[side][i].then_some(values[side][i]))
        }
        let (mut lower, mut upper) = (
            edge(&self.enabled, &self.values, 0),
            edge(&self.enabled, &self.values, 1),
        );
        let mut checked = ClipVolume::new(lower, upper);
        if started && checked.is_err() {
            // 换到另一个输入时丢弃上一控件留下的无效边界，避免它阻塞新的有效输入。
            self.reset();
            self.error = None;
            lower = edge(&self.enabled, &self.values, 0);
            upper = edge(&self.enabled, &self.values, 1);
            checked = ClipVolume::new(lower, upper);
        }
        match checked {
            Ok(shape) => {
                self.error = None;
                if changed && shape != self.saved.shape && pending.is_none() {
                    let after = Clip {
                        shape,
                        enabled: self.saved.enabled,
                        filter: self.saved.filter.clone(),
                    };
                    let gesture = self
                        .gesture
                        .get_or_insert_with(LiveGesture::default)
                        .clone();
                    *pending = Some(live_action(self.world, self.id, after.clone(), gesture));
                    self.sent = Some(after);
                }
            }
            Err(err) => self.error = Some(err.to_string()),
        }
        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        // 松手或失焦后回到文档状态；失败时不会把无效草稿留在控件里，也不会重复提交。
        if !held && pending.is_none() {
            self.gesture = None;
            self.sent = None;
            self.reset();
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        handle: &str,
        marked: &Marked,
        pending: &mut Option<Action>,
        viewport: bool,
    ) -> bool {
        if handle.parse::<u64>().ok() != Some(self.id.to_bits()) {
            return false;
        }
        ui.push_id(self.id, |ui| {
            let mut enabled = self.saved.enabled;
            if ui.checkbox(&mut enabled, "启用裁剪").changed() {
                self.gesture = None;
                self.sent = None;
                *pending = Some(self.change(Edit {
                    enabled: Some(enabled),
                    ..Default::default()
                }));
            }
            self.bounds(ui, pending);
            let changed = self.targets(ui, marked, pending, viewport);
            ui.separator();
            changed
        })
        .inner
    }
}
