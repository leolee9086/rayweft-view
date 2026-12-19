//! 属性窗只把一维指针位移转换成手柄输入。约束投影和历史仍属于 Gizmos。
use super::{Action, Editor, gizmo::stretch};
use glam::Vec3;
use rayweft_view::gizmos::{HandleSpec, Mode, Shape3};

/// 冻结方向和输入尺度，不能跨帧记住一个可能在插件卸载后重排的下标。
#[derive(Clone, Copy)]
pub(super) struct Scrub {
    axis: Vec3,
    mode: Mode,
    start_x: f32,
}

impl Scrub {
    fn sample(self, x: f32) -> Vec3 {
        let dx = x - self.start_x;
        match self.mode {
            Mode::Move => self.axis * (dx * 0.01),
            Mode::Rotate => self.axis * dx,
            Mode::Scale => stretch(self.axis, dx / 100.),
        }
    }
}

/// 平面和自由移动需要二维指针，留给视口。名称只负责标识贡献者，不用来推断动作。
pub(super) struct ScrubButton {
    name: String,
    axis: Vec3,
    mode: Mode,
    text: String,
    hint: String,
}

impl ScrubButton {
    /// 与视口的模式筛选一起更新，不在每个面板帧查表或重新组装标签。
    pub(super) fn for_handles(specs: &[HandleSpec]) -> Vec<Self> {
        specs
            .iter()
            .filter_map(|spec| {
                let axis = match spec.shape {
                    Shape3::Arrow(a) | Shape3::Ring(a) | Shape3::Scale(a) => Vec3::from(a),
                    Shape3::Uniform => Vec3::ONE,
                    Shape3::Center | Shape3::Plane { .. } => return None,
                };
                let mode = spec.shape.mode();
                let label = if specs
                    .iter()
                    .any(|s| s.name != spec.name && s.shape == spec.shape)
                {
                    // 同向的吸附手柄与普通手柄要能区分。
                    spec.name.as_str()
                } else if spec.shape == Shape3::Uniform {
                    "等比"
                } else {
                    match axis.to_array() {
                        [1., 0., 0.] => "X",
                        [0., 1., 0.] => "Y",
                        [0., 0., 1.] => "Z",
                        _ => spec.name.as_str(),
                    }
                };
                let (text, hint) = match mode {
                    Mode::Move => (format!("↔ {label}"), "向右每点移动 1 cm"),
                    Mode::Rotate => (format!("{label} °"), "向右每点旋转 1°"),
                    Mode::Scale => (format!("{label} ×"), "向右 100 点放大一倍，向左 100 点减半"),
                };
                Some(Self {
                    name: spec.name.clone(),
                    axis,
                    mode,
                    text,
                    hint: format!("{} · {hint}；松开提交", spec.name),
                })
            })
            .collect()
    }

    fn show(&self, ui: &mut egui::Ui) -> Option<Scrub> {
        let response = ui
            .push_id(&self.name, |ui| {
                ui.add(egui::Button::new(self.text.as_str()).sense(egui::Sense::drag()))
                    .on_hover_text(self.hint.as_str())
            })
            .inner;
        if !response.drag_started_by(egui::PointerButton::Primary) {
            return None;
        }
        let start_x = ui.input(|i| i.pointer.press_origin())?.x;
        Some(Scrub {
            axis: self.axis,
            mode: self.mode,
            start_x,
        })
    }
}

impl Editor {
    pub(super) fn scrub_controls(&mut self, ui: &mut egui::Ui) {
        let Some(row) = &self.row else { return };
        if self.gizmo.scrubs.is_empty() {
            return;
        }
        let mut start = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(if self.marked.is_empty() {
                "拖动当前"
            } else {
                "拖动多选"
            });
            for button in &self.gizmo.scrubs {
                if let Some(drag) = button.show(ui) {
                    start = Some((button.name.clone(), drag));
                }
            }
        });
        if let Some((name, drag)) = start
            && self.begin_drag(name, self.world_pivot(row))
        {
            self.drag = Some(drag);
        }
    }

    pub(super) fn poll_scrub(&mut self, ctx: &egui::Context) {
        let Some(drag) = self.drag else { return };
        let (pointer, released) = ctx.input(|i| {
            let p = i.pointer.interact_pos().filter(|_| i.focused && self.open);
            (p, i.pointer.primary_released() || !i.pointer.primary_down())
        });
        let Some(pos) = pointer else {
            self.cancel_drag();
            return;
        };
        if !matches!(self.pending, Some(Action::StartDrag(..))) {
            self.sample_drag(drag.sample(pos.x).to_array(), released);
            if released {
                self.drag = None;
            }
        }
    }
}
