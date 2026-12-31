//! 太阳与环境各自的色温：None 为原色（不染色）；开启后按开尔文给各自的光源染色。
//! 只读写 `Lighting` 的 sun_kelvin / environment_kelvin；换算、校验与持久化由光照定义负责。
use egui::{
    Align2, Color32, CursorIcon, DragValue, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, Ui,
    pos2, vec2,
};
use rayweft_view::environment::{
    ENVIRONMENT_KELVIN_PRESET, KELVIN_MAX, KELVIN_MIN, Lighting, NEUTRAL_KELVIN, SUN_KELVIN_PRESET,
};

/// 取值域、中性点与预设都来自光照定义，界面不另立一套数字。
pub(crate) const MIN: f32 = KELVIN_MIN;
pub(crate) const MAX: f32 = KELVIN_MAX;
pub(crate) const SUN_PRESET: f32 = SUN_KELVIN_PRESET;
pub(crate) const ENV_PRESET: f32 = ENVIRONMENT_KELVIN_PRESET;
/// 拖动色带时按 10 K 取整，读数不会出现 5327.418 K。
const STEP: f32 = 10.;
/// 色带底板色：未开启时就是一条写着「原色」的暗条。
pub(crate) const BAND: Color32 = Color32::from_rgb(20, 23, 30);
/// 色带在 6500 K 处标出中性点。
const NEUTRAL: f32 = NEUTRAL_KELVIN;

/// 黑体色到显示色的近似（Tanner Helland），只用于色带、手柄提示色。
pub(crate) fn blackbody(kelvin: f32) -> Color32 {
    let t = (kelvin / 100.).clamp(10., 400.);
    let r = if t <= 66. {
        255.
    } else {
        329.698_73 * (t - 60.).powf(-0.133_204_76)
    };
    let g = if t <= 66. {
        99.470_8 * t.ln() - 161.119_57
    } else {
        288.122_17 * (t - 60.).powf(-0.075_514_85)
    };
    let b = if t >= 66. {
        255.
    } else if t <= 19. {
        0.
    } else {
        138.517_73 * (t - 10.).ln() - 305.044_8
    };
    Color32::from_rgb(
        r.clamp(0., 255.) as u8,
        g.clamp(0., 255.) as u8,
        b.clamp(0., 255.) as u8,
    )
}

/// 色带位置（0..1）与开尔文互换；两端对齐 MIN / MAX。
pub(crate) fn position(kelvin: f32) -> f32 {
    ((kelvin - MIN) / (MAX - MIN)).clamp(0., 1.)
}

pub(crate) fn kelvin_at(position: f32) -> f32 {
    (MIN + position.clamp(0., 1.) * (MAX - MIN)).clamp(MIN, MAX)
}

/// 两组独立色温：太阳、环境。返回本帧是否改动。
pub(crate) fn card(ui: &mut Ui, lighting: &mut Lighting) -> bool {
    let mut changed = false;
    changed |= row(
        ui,
        "太阳",
        &mut lighting.sun_kelvin,
        SUN_PRESET,
        "给主光（太阳与阴影）染色，不影响天球本身。",
    );
    changed |= row(
        ui,
        "环境",
        &mut lighting.environment_kelvin,
        ENV_PRESET,
        "改变天球和环境光的冷暖；6500 K 保持原色。",
    );
    changed
}

/// 一行色温：开关、K 数值、复位，下面是一条暖冷色带。
fn row(ui: &mut Ui, name: &str, value: &mut Option<f32>, preset: f32, hint: &str) -> bool {
    let mut changed = false;
    let on = value.is_some();
    let mut k = value.unwrap_or(preset);
    ui.horizontal(|ui| {
        let mut enabled = on;
        if ui
            .checkbox(&mut enabled, name)
            .on_hover_text(format!("{hint}关闭后恢复原色。"))
            .changed()
        {
            *value = enabled.then_some(preset);
            changed = true;
        }
        let before = k;
        if ui
            .add_enabled(
                on,
                DragValue::new(&mut k)
                    .speed(STEP)
                    .range(MIN..=MAX)
                    .fixed_decimals(0)
                    .suffix(" K"),
            )
            .on_hover_text("直接输入或拖动；1000–15000 K")
            .changed()
        {
            k = k.clamp(MIN, MAX);
            *value = Some(k);
            changed |= k != before;
        }
        if ui
            .add_enabled(on && k != preset, egui::Button::new("复位").small())
            .on_hover_text(format!("回到默认 {preset:.0} K"))
            .clicked()
        {
            *value = Some(preset);
            changed = true;
        }
    });
    changed |= band(ui, value);
    changed
}

/// 暖冷色带：点按或拖动定位；未开启时是「原色」的暗条。
fn band(ui: &mut Ui, value: &mut Option<f32>) -> bool {
    let width = ui.available_width();
    let height = 26.;
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, height),
        if value.is_some() {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    let response = response.on_hover_text("暖 ← 1000 K · 6500 K 无偏色 · 15000 K → 冷；点按或拖动");
    let mut changed = false;
    if let Some(k) = value.as_mut() {
        if (response.clicked() || response.is_pointer_button_down_on())
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let t = (pointer.x - rect.left()) / rect.width();
            let next = (kelvin_at(t) / STEP).round() * STEP;
            let next = next.clamp(MIN, MAX);
            if next != *k {
                *k = next;
                changed = true;
            }
        }
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(if response.dragged() {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Grab
            });
        }
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8., BAND);
    match *value {
        Some(k) => {
            painter.add(ramp(ui, rect.shrink(1.)));
            // 6500 K 中性点。
            let x = rect.left() + rect.width() * position(NEUTRAL);
            painter.line_segment(
                [pos2(x, rect.top() + 4.), pos2(x, rect.bottom() - 4.)],
                Stroke::new(1., Color32::from_black_alpha(120)),
            );
            painter.text(
                pos2(rect.left() + 8., rect.center().y),
                Align2::LEFT_CENTER,
                "暖",
                FontId::proportional(10.),
                Color32::from_black_alpha(150),
            );
            painter.text(
                pos2(rect.right() - 8., rect.center().y),
                Align2::RIGHT_CENTER,
                "冷",
                FontId::proportional(10.),
                Color32::from_black_alpha(150),
            );
            // 深色轮廓让手柄在接近白点时仍可见。
            let x = rect.left() + rect.width() * position(k);
            painter.line_segment(
                [pos2(x, rect.top()), pos2(x, rect.bottom())],
                Stroke::new(3.5, Color32::from_black_alpha(190)),
            );
            painter.line_segment(
                [pos2(x, rect.top() + 1.), pos2(x, rect.bottom() - 1.)],
                Stroke::new(1.6, Color32::WHITE),
            );
            painter.circle_filled(pos2(x, rect.center().y), 7., Color32::from_black_alpha(205));
            painter.circle_filled(pos2(x, rect.center().y), 5.5, Color32::WHITE);
            painter.circle_filled(pos2(x, rect.center().y), 3.6, blackbody(k));
        }
        None => {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "原色",
                FontId::proportional(11.),
                Color32::from_rgb(120, 132, 150),
            );
        }
    }
    changed
}

/// 整条色带由 96 段黑体色拼成，缓存成一张纹理随圆角一起画。
fn ramp(ui: &Ui, rect: Rect) -> egui::epaint::RectShape {
    let key = egui::Id::new("rayweft/kelvin-ramp");
    let texture = ui
        .data(|d| d.get_temp::<TextureHandle>(key))
        .unwrap_or_else(|| {
            let n = 96;
            let pixels: Vec<Color32> = (0..n)
                .map(|i| blackbody(kelvin_at((i as f32 + 0.5) / n as f32)))
                .collect();
            let image = egui::ColorImage::new([n, 1], pixels);
            let texture =
                ui.ctx()
                    .load_texture("rayweft-kelvin", image, egui::TextureOptions::LINEAR);
            ui.data_mut(|d| d.insert_temp(key, texture.clone()));
            texture
        });
    let u = 0.5 / texture.size()[0] as f32;
    let uv = Rect::from_min_max(Pos2::new(u, 0.), Pos2::new(1. - u, 1.));
    egui::epaint::RectShape::filled(rect, 7, Color32::WHITE).with_texture(texture.id(), uv)
}
