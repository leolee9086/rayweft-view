//! 插件提供中文标签、参数顺序和合法范围。数值输入或拖动即时提交，松手或失焦即结束手势；
//! 同一手势内的连续采样合并为一步撤销，无效参数在面板和文档两侧都被拒绝。
use super::Action;
use bevy_ecs::prelude::{Entity, World};
use rayweft_view::transforms::{
    LiveGesture, SceneChange,
    modifiers::{Layer, Modifiers, Spec, Stack, State, TransformModifier, Transport},
    operation::{Operation, Target},
};
use std::sync::Arc;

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
    api: Option<Arc<Modifiers>>,
    manual: bool,
    stack: Stack,
    specs: Vec<Spec>,
    drafts: Vec<Layer>,
    state: Option<State>,
    seek: f64,
    gesture: Option<LiveGesture>,
}

fn live_action(
    api: &Option<Arc<Modifiers>>,
    target: Option<(bevy_ecs::world::WorldId, Entity, u64)>,
    layer: Layer,
    gesture: LiveGesture,
) -> Option<Action> {
    let api = api.clone()?;
    let (world, entity, _) = target?;
    Some(Action::Operation(Operation::new(
        Target::Local(world, entity),
        move |_, w, id, publish| {
            api.configure_live(w, id, layer, &gesture, |w| {
                publish(w, SceneChange::Poses(Vec::new()))
            })
        },
    )))
}

impl Controls {
    pub(super) fn sync(&mut self, api: &Arc<Modifiers>, w: &World, id: Option<Entity>) -> bool {
        let state = Modifiers::state(w);
        let changed = self.state.is_none_or(|s| {
            s.playing != state.playing || s.active != state.active || s.seconds != state.seconds
        });
        self.state = Some(state);
        let target = id.map(|e| (w.id(), e, api.revision()));
        self.api = Some(api.clone());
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
        if target != self.target {
            // 换对象、换文档或插件重载：旧手势和草稿全部作废。
            self.gesture = None;
        }
        self.target = target;
        self.specs = api.specs();
        self.stack = stack;
        self.drafts = self.stack.layers().to_vec();
        true
    }

    /// 结束进行中的参数手势，草稿回到已提交的挂载栈。
    pub(super) fn end_gesture(&mut self) {
        self.gesture = None;
        self.drafts = self.stack.layers().to_vec();
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        selected: Option<&str>,
        pending: &mut Option<Action>,
        error: &mut Option<String>,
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
            let mut held = false;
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
                    let mut changed = false;
                    egui::Grid::new("parameters").show(ui, |ui| {
                        for (v, p) in layer.values.iter_mut().zip(&spec.parameters) {
                            ui.label(&p.label);
                            let response =
                                ui.add(egui::DragValue::new(v).speed(0.01).range(p.min..=p.max));
                            changed |= response.changed();
                            held |= response.has_focus()
                                || response.dragged()
                                || response.is_pointer_button_down_on();
                        }
                        ui.end_row();
                    });
                    if changed {
                        match spec.check(&layer.values) {
                            Ok(()) => {
                                if pending.is_none() {
                                    let gesture = self
                                        .gesture
                                        .get_or_insert_with(LiveGesture::default)
                                        .clone();
                                    if let Some(action) =
                                        live_action(&self.api, self.target, layer.clone(), gesture)
                                    {
                                        *pending = Some(action);
                                        *error = None;
                                    }
                                }
                            }
                            Err(err) => *error = Some(err.to_string()),
                        }
                    }
                });
            }
            // 松手或失焦后复位草稿，失败时未写入的值不会停留在输入框里。
            if !held {
                self.end_gesture();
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
