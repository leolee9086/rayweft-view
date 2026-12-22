//! 属性面板持有当前框的边界草稿；应用后仍由文档事务提供下一份快照。
use super::{Action, Marked};
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};
use rayweft_view::{
    clipping::ClipVolume,
    transforms::{
        clip_edit::{Edit, Targets},
        clips::{Clip, clip},
        operation::Target,
    },
};

pub(super) struct Controls {
    world: WorldId,
    id: Entity,
    saved: Clip,
    // 关闭一个面时保留输入值，便于在应用前反复切换。
    enabled: [[bool; 3]; 2],
    values: [[f32; 3]; 2],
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
            // 开关和过滤立即生效，不应覆盖尚未提交的尺寸草稿。
            let shape_changed = s.saved.shape != config.shape;
            if !shape_changed
                && s.saved.enabled == config.enabled
                && std::sync::Arc::ptr_eq(&s.saved.filter, &config.filter)
            {
                return false;
            }
            s.saved = config.clone();
            if shape_changed {
                s.reset();
            }
            return true;
        }
        let mut s = Self {
            world: w.id(),
            id,
            saved: config.clone(),
            enabled: [[false; 3]; 2],
            values: [[0.; 3]; 2],
        };
        s.reset();
        *slot = Some(s);
        true
    }

    fn change(&self, edit: Edit) -> Action {
        Action::Operation(edit.on(Target::Local(self.world, self.id)))
    }

    fn bounds(&mut self, ui: &mut egui::Ui, pending: &mut Option<Action>) {
        ui.weak("局部边界（米） · 取消勾选可打开该面");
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
                            ui.checkbox(enabled, "");
                            ui.add_enabled(
                                *enabled,
                                egui::DragValue::new(&mut self.values[side][i])
                                    .speed(0.01)
                                    .max_decimals(6),
                            );
                        });
                    }
                    ui.end_row();
                }
            });
        let edge =
            |s: usize| std::array::from_fn(|i| self.enabled[s][i].then_some(self.values[s][i]));
        let (lower, upper) = (edge(0), edge(1));
        let dirty = (lower, upper) != self.saved.shape.bounds();
        let shape = ClipVolume::new(lower, upper);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(dirty && shape.is_ok(), egui::Button::new("应用边界"))
                .clicked()
            {
                *pending = Some(self.change(Edit {
                    lower: Some(lower),
                    upper: Some(upper),
                    ..Default::default()
                }));
            }
            if ui
                .add_enabled(dirty, egui::Button::new("还原草稿"))
                .clicked()
            {
                self.reset();
            }
        });
        if let Err(err) = shape {
            ui.colored_label(ui.visuals().error_fg_color, err.to_string());
        }
    }

    fn targets(&self, ui: &mut egui::Ui, marked: &Marked, pending: &mut Option<Action>) {
        let filter = &self.saved.filter;
        let count = filter
            .include
            .as_ref()
            .map_or_else(|| "全部".to_owned(), |v| v.len().to_string());
        ui.label(format!(
            "包含 {count} · 排除 {} · 多选 {}",
            filter.exclude.len(),
            marked.len()
        ));
        ui.horizontal_wrapped(|ui| {
            // 点击时才冻结名单，之后切换行或清空多选不影响框。
            let set = |filter| {
                self.change(Edit {
                    filter: Some(filter),
                    ..Default::default()
                })
            };
            if ui
                .add_enabled(!marked.is_empty(), egui::Button::new("包含多选"))
                .clicked()
            {
                let mut t = Targets::snapshot(filter);
                t.include = Some(marked.iter().cloned().collect());
                *pending = Some(set(t));
            }
            if ui
                .add_enabled(!marked.is_empty(), egui::Button::new("排除多选"))
                .clicked()
            {
                let mut t = Targets::snapshot(filter);
                t.exclude = marked.iter().cloned().collect();
                *pending = Some(set(t));
            }
            if ui.button("恢复全部").clicked() {
                *pending = Some(set(Targets::default()));
            }
        });
        ui.weak("在世界多选中加入网格，点击替换对应名单。排除优先。");
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        handle: &str,
        marked: &Marked,
        pending: &mut Option<Action>,
    ) {
        if handle.parse::<u64>().ok() != Some(self.id.to_bits()) {
            return;
        }
        ui.push_id(self.id, |ui| {
            let mut enabled = self.saved.enabled;
            if ui.checkbox(&mut enabled, "启用裁剪").changed() {
                *pending = Some(self.change(Edit {
                    enabled: Some(enabled),
                    ..Default::default()
                }));
            }
            self.bounds(ui, pending);
            self.targets(ui, marked, pending);
            ui.separator();
        });
    }
}
