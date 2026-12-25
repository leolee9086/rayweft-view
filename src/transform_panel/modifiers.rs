//! 插件提供中文标签、参数顺序和合法范围。草稿只在按下应用时提交一次。
use super::Action;
use bevy_ecs::prelude::{Entity, World};
use rayweft_view::transforms::modifiers::{
    Layer, Modifiers, Spec, Stack, State, TransformModifier, Transport,
};

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Set { layer: Layer },
    Remove { kind: String },
    Reset,
}

#[derive(Default)]
pub(super) struct Controls {
    target: Option<(bevy_ecs::world::WorldId, Entity, u64)>,
    manual: bool,
    stack: Stack,
    specs: Vec<Spec>,
    drafts: Vec<Layer>,
    state: Option<State>,
    seek: f64,
}
impl Controls {
    pub(super) fn sync(&mut self, api: &Modifiers, w: &World, id: Option<Entity>) -> bool {
        let state = Modifiers::state(w);
        let changed = self.state.is_none_or(|s| {
            s.playing != state.playing || s.active != state.active || s.seconds != state.seconds
        });
        self.state = Some(state);
        let target = id.map(|e| (w.id(), e, api.revision()));
        let stack = id
            .and_then(|e| w.get::<Stack>(e))
            .cloned()
            .unwrap_or_default();
        let manual = id.is_some_and(|e| w.get::<TransformModifier>(e).is_some());
        let changed = changed || self.manual != manual;
        self.manual = manual;
        if target == self.target && self.stack == stack {
            return changed;
        }
        self.target = target;
        self.specs = api.specs();
        self.stack = stack;
        self.drafts = self.stack.layers().to_vec();
        true
    }
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        selected: Option<&str>,
        pending: &mut Option<Action>,
    ) {
        let Some(state) = self.state else { return };
        ui.separator();
        if let Some((_, id, _)) = self.target
            && let Some(entity) = selected
            && id.to_bits().to_string() == entity
        {
            let edit = |command| Action::Modifier(entity.to_string(), command);
            if self.manual
                && ui
                    .button("重置手动变换")
                    .on_hover_text("恢复首次编辑前的局部矩阵，可撤销")
                    .clicked()
            {
                *pending = Some(edit(Edit::Reset));
            }
            for (index, layer) in self.drafts.iter_mut().enumerate() {
                ui.push_id((id, &self.stack.layers()[index].kind), |ui| {
                    let spec = self.specs.iter().find(|s| s.key == layer.kind);
                    let title = spec.map_or(layer.kind.as_str(), |s| s.label.as_str());
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(title);
                        if spec.is_some() && ui.checkbox(&mut layer.enabled, "启用").changed() {
                            let mut saved = self.stack.layers()[index].clone();
                            saved.enabled = layer.enabled;
                            *pending = Some(edit(Edit::Set { layer: saved }));
                        }
                        if ui.button("移除").clicked() {
                            *pending = Some(edit(Edit::Remove {
                                kind: layer.kind.clone(),
                            }));
                        }
                    });
                    let Some(spec) = spec else {
                        ui.weak("插件已卸载，参数已保留");
                        return;
                    };
                    if layer.values.len() != spec.parameters.len() {
                        ui.weak("参数格式已变更，请移除后重新挂载");
                        return;
                    }
                    egui::Grid::new("parameters").show(ui, |ui| {
                        for (v, p) in layer.values.iter_mut().zip(&spec.parameters) {
                            ui.label(&p.label);
                            ui.add(egui::DragValue::new(v).speed(0.01).range(p.min..=p.max));
                            ui.end_row();
                        }
                    });
                    if ui
                        .add_enabled(
                            layer != &self.stack.layers()[index],
                            egui::Button::new("应用参数"),
                        )
                        .clicked()
                    {
                        *pending = Some(edit(Edit::Set {
                            layer: layer.clone(),
                        }));
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                for spec in &self.specs {
                    if !self.drafts.iter().any(|d| d.kind == spec.key)
                        && ui.button(format!("挂载{}", spec.label)).clicked()
                    {
                        *pending = Some(edit(Edit::Set {
                            layer: spec.defaults(),
                        }));
                    }
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("文档动画  {:.3} 秒", state.seconds));
            let (label, op) = if state.playing {
                ("暂停", Transport::Pause)
            } else {
                ("播放", Transport::Play)
            };
            if ui.button(label).clicked() {
                *pending = Some(Action::Playback(op));
            }
            if ui
                .add_enabled(state.active, egui::Button::new("停止"))
                .clicked()
            {
                *pending = Some(Action::Playback(Transport::Stop));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::DragValue::new(&mut self.seek)
                    .speed(0.01)
                    .range(0.0..=f64::MAX)
                    .suffix(" 秒"),
            );
            if ui.button("定位并暂停").clicked() {
                *pending = Some(Action::Playback(Transport::Seek { seconds: self.seek }));
            }
        });
        if state.active {
            ui.weak("编辑时自动停止，恢复创作姿态。");
        }
    }
}
