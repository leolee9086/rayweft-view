//! 只依赖 egui 的共用控件。宿主与独立编译的面板插件不需要相互依赖。
use egui::{Align, Color32 as C, Frame, Pos2, Rect, Slider, Stroke, Ui, Widget, vec2};

/// 同一窗口只保留最近的成功和最近的失败。新成功不能替人确认旧错误。
/// 这里仅管展示；任务顺序和文档归属由宿主判定，关闭窗口也不会撤销工作。
#[derive(Default)]
pub struct SaveFeedback {
    success: Option<String>,
    failure: Option<String>,
}

impl SaveFeedback {
    pub fn saved(&mut self, message: String) {
        self.success = Some(message);
    }
    pub fn failed(&mut self, message: String) {
        self.failure = Some(message);
    }
    pub fn success(&self) -> Option<&str> {
        self.success.as_deref()
    }
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }
    pub fn show(&mut self, ui: &mut Ui) {
        if let Some(msg) = &self.failure {
            ui.colored_label(ui.visuals().error_fg_color, msg);
            if ui.small_button("关闭保存错误").clicked() {
                self.failure = None;
            }
        }
        if let Some(msg) = &self.success {
            ui.label(msg);
            if ui.small_button("关闭保存提示").clicked() {
                self.success = None;
            }
        }
    }
}

pub fn card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .corner_radius(12)
        .inner_margin(11)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        });
}

#[derive(Clone, Copy, Debug, Hash)]
pub enum Ramp {
    Amount,
    Light,
    Temperature,
    Normal,
}

impl Ramp {
    // 每种色带只在对应窗口首次使用时上传。左右端点对齐首尾像素中心，
    // 其余位置由线性采样插值，圆角和抗锯齿交给 egui 的矩形绘制。
    fn background(self, ui: &Ui, rect: Rect) -> egui::epaint::RectShape {
        let key = egui::Id::new(("rayweft/gradient", self));
        let cached = ui.data(|d| d.get_temp::<egui::TextureHandle>(key));
        let texture = cached.unwrap_or_else(|| {
            let colors = match self {
                Self::Amount => vec![[23, 30, 40], [52, 87, 104], [61, 151, 139]],
                Self::Light => vec![[12, 14, 18], [85, 89, 98], [203, 206, 212]],
                Self::Temperature => vec![
                    [155, 65, 19],
                    [210, 156, 108],
                    [204, 207, 215],
                    [127, 163, 225],
                    [68, 112, 200],
                ],
                Self::Normal => vec![[51, 43, 86], [74, 70, 124], [106, 130, 208]],
            };
            let pixels = colors
                .into_iter()
                .map(|[r, g, b]| C::from_rgb(r, g, b))
                .collect::<Vec<_>>();
            let image = egui::ColorImage::new([pixels.len(), 1], pixels);
            let texture =
                ui.ctx()
                    .load_texture("parameter-ramp", image, egui::TextureOptions::LINEAR);
            ui.data_mut(|d| d.insert_temp(key, texture.clone()));
            texture
        });
        let u = 0.5 / texture.size()[0] as f32;
        let uv = Rect::from_min_max(Pos2::new(u, 0.), Pos2::new(1. - u, 1.));
        egui::epaint::RectShape::filled(rect, 8, C::WHITE).with_texture(texture.id(), uv)
    }
}

// 使用独立的左对齐布局。Ui::place 会把短标题居中，白色刻度线也容易穿过文字。
// 标题不接管按键和拖动；在刻度线与浅色底上加一圈窄阴影保留字形。
fn ramp_label(ui: &mut Ui, rect: Rect, label: &str) -> egui::Id {
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    let (pos, text, response) = egui::Label::new(label)
        .selectable(false)
        .truncate()
        .layout_in_ui(&mut row);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Label, row.is_enabled(), label)
    });
    if row.is_rect_visible(response.rect) {
        for offset in [vec2(-1., 0.), vec2(1., 0.), vec2(0., -1.), vec2(0., 1.)] {
            row.painter().galley_with_override_text_color(
                pos + offset,
                text.clone(),
                C::from_black_alpha(130),
            );
        }
        row.painter()
            .galley_with_override_text_color(pos, text, C::WHITE);
    }
    response.id
}

/// 沿用原生 Slider 的范围映射、对数零点、步进、键盘和可编辑数值。
/// 仅改变轨道外观，不用另一套公式从指针位置反推值。
pub fn parameter<'a>(label: &'a str, slider: Slider<'a>, ramp: Ramp) -> impl Widget + 'a {
    track(label, slider.clamping(egui::SliderClamping::Edits), ramp)
}

/// 材质滑轨是常用区间，不限制直接键入的值，也不能在显示时改写外部配方。
pub fn material_parameter<'a>(label: &'a str, slider: Slider<'a>, ramp: Ramp) -> impl Widget + 'a {
    track(label, slider.clamping(egui::SliderClamping::Never), ramp)
}

fn track<'a>(label: &'a str, slider: Slider<'a>, ramp: Ramp) -> impl Widget + 'a {
    move |ui: &mut Ui| {
        let width = ui.available_width();
        let value_width = 84.;
        let background = ui.painter().add(egui::Shape::Noop);
        let response = ui
            .scope(|ui| {
                let s = ui.spacing_mut();
                s.item_spacing.x = 0.;
                s.button_padding.x = 4.;
                s.interact_size = vec2(value_width, 36.);
                s.slider_width = (width - value_width).max(64.);
                let v = ui.visuals_mut();
                v.slider_trailing_fill = false;
                v.override_text_color = Some(C::WHITE);
                let w = &mut v.widgets;
                w.inactive.bg_fill = C::TRANSPARENT;
                w.inactive.weak_bg_fill = C::from_black_alpha(180);
                w.inactive.bg_stroke = Stroke::NONE;
                w.inactive.fg_stroke = Stroke::new(1.5, C::WHITE);
                w.hovered.bg_fill = C::WHITE;
                w.active.bg_fill = C::WHITE;
                ui.add(slider.handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.09 }))
            })
            .inner;
        let rect = response.rect;
        if ui.is_rect_visible(rect) {
            ui.painter().set(background, ramp.background(ui, rect));
        }
        let mut name_rect = rect.shrink2(vec2(10., 0.));
        name_rect.max.x -= value_width;
        response.labelled_by(ramp_label(ui, name_rect, label))
    }
}
