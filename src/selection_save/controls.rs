//! 编辑与另存共用一份表单；只有明确“应用”才会改变当前选区的偏好。
use super::{Selection, SelectionOrigin as Origin, Stamp};

#[derive(Default)]
pub(crate) struct Controls {
    pub(super) applied: Option<(Stamp, Origin)>,
    pub(super) draft: Option<Draft>,
    confirmed: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Page {
    Menu([f32; 2]),
    Edit,
    #[cfg(windows)]
    Save,
}

pub(super) struct Draft {
    pub(super) selection: Selection,
    pub(super) page: Page,
    choice: Origin,
    hit: Option<[f32; 3]>,
    custom: [f32; 3],
    pub(super) error: Option<String>,
}

#[derive(Default)]
enum Action {
    #[default]
    Wait,
    Open(Page),
    Confirm,
    Cancel,
}

impl Controls {
    pub(crate) fn modal(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn origin(&self, selection: &Selection) -> Origin {
        self.applied
            .filter(|(stamp, _)| !selection.pinned && *stamp == selection.stamp)
            .map(|(_, origin)| origin)
            .unwrap_or_default()
    }

    pub(super) fn begin(&mut self, selection: Selection, page: Page, hit: Option<[f32; 3]>) {
        let choice = self.origin(&selection);
        let custom = match choice {
            Origin::Custom { point } => point,
            _ => hit.unwrap_or_default(),
        };
        self.draft = Some(Draft {
            selection,
            page,
            choice,
            hit,
            custom,
            error: None,
        });
        self.confirmed = false;
    }

    pub(super) fn take_confirmed(&mut self) -> Option<Draft> {
        if std::mem::take(&mut self.confirmed) {
            self.draft.take()
        } else {
            None
        }
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context) {
        let Some(draft) = &mut self.draft else { return };
        let action = match draft.page {
            Page::Menu(pixel) => menu(ctx, pixel),
            _ => draft.options(ctx),
        };
        match action {
            Action::Wait => return,
            Action::Open(page) => draft.page = page,
            Action::Confirm => self.confirmed = true,
            Action::Cancel => self.draft = None,
        }
        ctx.request_repaint();
    }
}

fn menu(ctx: &egui::Context, pixel: [f32; 2]) -> Action {
    let pos = egui::pos2(pixel[0], pixel[1]) / ctx.pixels_per_point();
    let mut action = Action::Wait;
    let popup = egui::Area::new("selection-actions".into())
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .movable(false)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(154.);
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                    #[cfg(windows)]
                    if ui.button("另存选中…").clicked() {
                        action = Action::Open(Page::Save);
                    }
                    if ui.button("编辑摆放原点…").clicked() {
                        action = Action::Open(Page::Edit);
                    }
                });
            });
        });
    // 打开菜单本身是右键释放，不应被同帧的 clicked_elsewhere() 关闭。
    let dismiss = ctx.input(|i| {
        i.key_pressed(egui::Key::Escape)
            || !i.focused
            || (i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !popup.response.rect.contains(p)))
    });
    if dismiss { Action::Cancel } else { action }
}

impl Draft {
    pub(super) fn origin(&self) -> Origin {
        match self.choice {
            Origin::Custom { .. } => Origin::Custom { point: self.custom },
            other => other,
        }
    }

    fn options(&mut self, ctx: &egui::Context) -> Action {
        let mut action = Action::Wait;
        let editing = matches!(self.page, Page::Edit);
        let modal = egui::Modal::new("selection-origin".into()).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 48.).clamp(240., 400.));
            ui.heading(if editing {
                "编辑摆放原点"
            } else {
                "另存选中"
            });
            let target = if self.selection.pinned {
                "绑定对象"
            } else {
                "当前选区"
            };
            ui.label(format!(
                "{target} · {} 项，共用一个原点",
                self.selection.roots.len()
            ));
            ui.separator();
            ui.strong("摆放原点");
            ui.radio_value(&mut self.choice, Origin::World, "世界原点（保留原位）");
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut self.choice, Origin::BottomCenter, "底面中心");
                ui.radio_value(&mut self.choice, Origin::TopCenter, "顶面中心");
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .radio(matches!(self.choice, Origin::Custom { .. }), "自定义挂点")
                    .clicked()
                {
                    self.choice = Origin::Custom { point: self.custom };
                }
                if let Some(point) = self.hit
                    && ui.button("取右键命中点").clicked()
                {
                    self.custom = point;
                    self.choice = Origin::Custom { point };
                }
            });
            if matches!(self.choice, Origin::Custom { .. }) {
                ui.small("世界坐标 · 米（Y 向上）");
                ui.horizontal_wrapped(|ui| {
                    for (axis, x) in ["X", "Y", "Z"].into_iter().zip(&mut self.custom) {
                        ui.add(
                            egui::DragValue::new(x)
                                .prefix(format!("{axis} "))
                                .speed(0.001)
                                .min_decimals(4)
                                .max_decimals(7),
                        );
                    }
                });
            }
            ui.add_space(4.);
            ui.weak(if editing {
                "应用到当前选区的手柄和另存默认值。改选后重置，不移动模型。"
            } else {
                "仅平移导出副本，不改变源模型。下一步选择格式和位置。"
            });
            if let Some(message) = &self.error {
                ui.colored_label(egui::Color32::LIGHT_RED, message);
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .button(if editing { "应用" } else { "选择文件…" })
                    .clicked()
                {
                    action = Action::Confirm;
                }
                if ui.button("取消").clicked() {
                    action = Action::Cancel;
                }
            });
        });
        if modal.should_close() {
            Action::Cancel
        } else {
            action
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection(document: u64, revision: u64, pinned: bool) -> Selection {
        Selection {
            stamp: Stamp {
                document,
                selection: revision,
                tree: 1,
            },
            roots: Vec::new(),
            pinned,
        }
    }

    #[test]
    fn placement_defaults_are_local_to_the_selection_and_not_the_save_dialog() {
        let mut ui = Controls::default();
        let edited = selection(1, 2, false);
        ui.applied = Some((edited.stamp, Origin::TopCenter));
        assert_eq!(ui.origin(&edited), Origin::TopCenter);
        assert_eq!(ui.origin(&selection(1, 3, false)), Origin::World);
        assert_eq!(ui.origin(&selection(2, 2, false)), Origin::World);
        assert_eq!(ui.origin(&selection(1, 2, true)), Origin::World);
        ui.begin(edited, Page::Edit, Some([0.1, 0.8, -0.2]));
        let draft = ui.draft.as_mut().unwrap();
        draft.choice = Origin::Custom { point: [0.; 3] };
        assert_eq!(
            draft.origin(),
            Origin::Custom {
                point: [0.1, 0.8, -0.2]
            }
        );
        assert!(ui.take_confirmed().is_none());
        assert_eq!(ui.origin(&selection(1, 2, false)), Origin::TopCenter);
    }
}
