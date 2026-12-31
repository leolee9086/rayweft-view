//! egui 只展示贡献并发出选中请求。插件回调在归还窗口/ECS 后执行。
use super::{App, Arc, Route, State, Subject, item};

pub(crate) struct Popup {
    subject: Subject,
    pixel: [f32; 2],
    rows: Vec<(Arc<Route>, State)>,
    chosen: Option<Arc<Route>>,
}

impl Popup {
    pub(super) fn new(app: &App, subject: Subject, pixel: [f32; 2]) -> Option<Self> {
        let rows: Vec<_> = app
            .input
            .menu
            .0
            .iter()
            .filter_map(|route| {
                let state = (item(route).state)(app, &subject);
                (state != State::Hidden).then(|| (route.clone(), state))
            })
            .collect();
        (!rows.is_empty()).then_some(Self {
            subject,
            pixel,
            rows,
            chosen: None,
        })
    }

    pub(crate) fn take_chosen(slot: &mut Option<Self>) -> Option<(Arc<Route>, Subject)> {
        let route = slot.as_mut()?.chosen.take()?;
        Some((route, slot.take()?.subject))
    }

    /// 返回是否取消。外部按下即取消，打开菜单本身的右键释放不算。
    pub(crate) fn dismissed(&mut self, ctx: &egui::Context) -> bool {
        show(ctx, self.pixel, &self.rows, &mut self.chosen)
    }
}

// 只负责绘制和返回按下的那一条路由；不需要文档、视口或任何业务服务。
fn show(
    ctx: &egui::Context,
    pixel: [f32; 2],
    rows: &[(Arc<Route>, State)],
    chosen: &mut Option<Arc<Route>>,
) -> bool {
    let pos = egui::pos2(pixel[0], pixel[1]) / ctx.pixels_per_point();
    let area = egui::Area::new("selection-actions".into())
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .movable(false)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(168.);
                // 层级导航和对象命令同时出现时，给小视口保留末行操作。
                if rows.len() as f32 * 46. > ctx.content_rect().height() {
                    let spacing = ui.spacing_mut();
                    spacing.item_spacing.y = 2.;
                    spacing.interact_size.y = 28.;
                    spacing.button_padding.y = 2.;
                }
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                    let mut group = None;
                    for (route, state) in rows {
                        let next = item(route).group;
                        if group.replace(next).is_some_and(|prev| prev != next) {
                            ui.separator();
                        }
                        let response = ui.add_enabled(
                            *state == State::Enabled,
                            egui::Button::new(route.description),
                        );
                        if let State::Disabled(reason) = state {
                            response.on_disabled_hover_text(*reason);
                        } else if response.clicked() {
                            *chosen = Some(route.clone());
                            ctx.request_repaint();
                        }
                    }
                });
            });
        });
    ctx.input(|i| {
        i.key_pressed(egui::Key::Escape)
            || !i.focused
            || (i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !area.response.rect.contains(p)))
    })
}

#[cfg(test)]
#[path = "../../tests/unit/viewport_menu.rs"]
mod tests;
