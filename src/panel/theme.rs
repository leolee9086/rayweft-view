//! 主视口只共享控件样式；不透明底板属于独立工具窗，不能遮住三维画面。
use egui::{Color32 as C, Context, FontId, Stroke, TextStyle, Ui, vec2};

pub(super) fn configure(ctx: &Context) {
    // winit 每次收到系统主题事件都会更新 RawInput。显式选择深色，避免浅色
    // 系统把文字切回深灰。所有尺寸均为逻辑点，由 egui 跟随窗口 DPI 缩放。
    ctx.set_theme(egui::Theme::Dark);
    ctx.global_style_mut(|style| {
        for (key, size) in [
            (TextStyle::Small, 14.),
            (TextStyle::Body, 16.),
            (TextStyle::Button, 16.),
            (TextStyle::Heading, 21.),
        ] {
            style.text_styles.insert(key, FontId::proportional(size));
        }
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(15.));
        let s = &mut style.spacing;
        s.interact_size = vec2(44., 32.);
        s.button_padding = vec2(8., 4.);
        s.item_spacing = vec2(7., 7.);
        s.icon_width = 18.;
        s.icon_width_inner = 11.;
        s.slider_rail_height = 6.;
        s.scroll = egui::style::ScrollStyle::thin();

        let v = &mut style.visuals;
        let text = C::from_rgb(236, 241, 248);
        let accent = C::from_rgb(107, 228, 204);
        v.panel_fill = C::from_rgb(13, 16, 22);
        v.window_fill = C::from_rgb(27, 31, 40);
        v.faint_bg_color = C::from_rgb(25, 29, 36);
        v.extreme_bg_color = C::from_rgb(7, 10, 15);
        v.weak_text_color = Some(C::from_rgb(179, 194, 212));
        v.hyperlink_color = accent;
        v.error_fg_color = C::from_rgb(255, 146, 143);
        v.selection.bg_fill = C::from_rgb(22, 99, 96);
        v.selection.stroke = Stroke::new(1.5, C::WHITE);
        v.slider_trailing_fill = true;
        v.disabled_alpha = 0.57;
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke = Stroke::new(1., text);
        w.noninteractive.bg_stroke = Stroke::new(1., C::from_rgb(65, 77, 94));
        w.inactive.weak_bg_fill = C::from_rgb(39, 45, 55);
        w.inactive.bg_stroke = Stroke::new(1., C::from_rgb(65, 74, 89));
        w.inactive.bg_fill = C::from_rgb(74, 87, 105);
        w.inactive.fg_stroke = Stroke::new(1.3, text);
        w.hovered.weak_bg_fill = C::from_rgb(69, 85, 105);
        w.hovered.bg_fill = C::from_rgb(57, 107, 113);
        w.active.weak_bg_fill = C::from_rgb(26, 91, 89);
        w.active.bg_fill = C::from_rgb(28, 112, 108);
        for state in [&mut w.hovered, &mut w.active] {
            state.fg_stroke = Stroke::new(1.5, C::WHITE);
            state.bg_stroke = Stroke::new(1., accent);
            state.expansion = 0.;
        }
        for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            state.corner_radius = 6.into();
        }
    });
}

pub(crate) fn tool_panel(root: &mut Ui, show: impl FnOnce(&mut Ui)) {
    let frame = egui::Frame::central_panel(root.style()).inner_margin(12);
    egui::CentralPanel::default().frame(frame).show(root, show);
}
