//! 太阳方位与高度的直接操控：北朝上的真圆水平罗盘 + 相邻的独立垂直高度尺。
//! 只读写 `Lighting` 已有的方位、高度、天球跟随与主光，不引入时间、日期或地理位置。
use egui::{
    Align2, Color32, CursorIcon, DragValue, FontId, Key, Pos2, Rect, Sense, Shape, Slider, Stroke,
    Ui, Vec2, pos2, vec2,
};
use rayweft_ui::{Ramp, parameter};
use rayweft_view::environment::Lighting;

/// 圆环外留给刻度与天球零点标记的像素。
const PAD: f32 = 16.;
/// 高度尺宽度（轨道 + 刻度 + 「天顶 / 地平」字）。
pub(crate) const RULER: f32 = 64.;
/// 罗盘与高度尺之间的间隙。
pub(crate) const GAP: f32 = 8.;
const MAX_DIAMETER: f32 = 300.;
const MIN_DIAMETER: f32 = 128.;
/// 圆心死区：指针离圆心太近时方位不可靠，保持上一次方位。
const DEAD_ZONE: f32 = 6.;

pub(crate) const FACE: Color32 = Color32::from_rgb(14, 17, 23);
const DISC: Color32 = Color32::from_rgb(22, 26, 34);
const RING: Color32 = Color32::from_rgb(86, 100, 120);
const TICK: Color32 = Color32::from_rgb(104, 118, 138);
const TICK_MAJOR: Color32 = Color32::from_rgb(158, 174, 196);
const LABEL: Color32 = Color32::from_rgb(190, 204, 222);
const LABEL_DIM: Color32 = Color32::from_rgb(124, 138, 158);
const GRID: Color32 = Color32::from_rgb(40, 47, 60);
pub(crate) const SUN: Color32 = Color32::from_rgb(255, 203, 92);
const SUN_CORE: Color32 = Color32::from_rgb(255, 246, 214);
const SUN_LINE: Color32 = Color32::from_rgb(214, 168, 78);
const SHADOW: Color32 = Color32::from_rgb(72, 84, 102);
/// 阴影方向的影点与文字：比虚线亮，能和暖色日照一眼区分。
const SHADOW_MARK: Color32 = Color32::from_rgb(132, 146, 168);
/// 天球零点标记，与主题强调色一致。
const SKY: Color32 = Color32::from_rgb(107, 228, 204);

/// 罗盘直径随可用宽度缩放：窄栏仍能点中，宽栏不无限放大。
fn diameter(width: f32) -> f32 {
    (width - RULER - GAP).clamp(MIN_DIAMETER, MAX_DIAMETER)
}

/// 方位角（度，北 0°、东 90°，顺时针）对应的屏幕方向：北朝上、东朝右。
pub(crate) fn direction(azimuth: f32) -> Vec2 {
    let (s, c) = azimuth.to_radians().sin_cos();
    vec2(s, -c)
}

/// 盘面偏移对应的方位角：北 0°、顺时针，落在 [0, 360)。
pub(crate) fn bearing(offset: Vec2) -> f32 {
    offset.x.atan2(-offset.y).to_degrees().rem_euclid(360.)
}

/// 一帧里罗盘与高度尺的矩形；测试用它把角度换算成点击位置。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    pub compass: Rect,
    pub ruler: Rect,
    pub center: Pos2,
    pub radius: f32,
    /// 高度尺上 90° 天顶与 0° 地平对应的 y。
    pub top: f32,
    pub bottom: f32,
}

/// 把整行矩形切成罗盘（左）与高度尺（右），两者等高；宽栏时整对居中。
pub(crate) fn layout(row: Rect) -> Geometry {
    let d = diameter(row.width());
    let total = d + GAP + RULER;
    let x = row.min.x + ((row.width() - total) * 0.5).max(0.);
    let compass = Rect::from_min_size(pos2(x, row.min.y), vec2(d, d));
    let ruler = Rect::from_min_size(pos2(x + d + GAP, row.min.y), vec2(RULER, d));
    Geometry {
        compass,
        ruler,
        center: compass.center(),
        radius: d * 0.5 - PAD,
        top: ruler.top() + 14.,
        bottom: ruler.bottom() - 14.,
    }
}

/// 高度角 → 高度尺上的 y（0° 在底端，90° 在顶端）。
pub(crate) fn elevation_y(elevation: f32, top: f32, bottom: f32) -> f32 {
    bottom - (elevation / 90.).clamp(0., 1.) * (bottom - top)
}

/// 高度尺上的 y → 高度角；出界夹到 0° / 90°。
pub(crate) fn elevation_at(y: f32, top: f32, bottom: f32) -> f32 {
    ((bottom - y) / (bottom - top) * 90.).clamp(0., 90.)
}

/// 方位角的中文读法：北 0°、东 90°、南 180°、西 270°，扇区内再报偏离主方位的角度。
pub(crate) fn reading(azimuth: f32) -> String {
    let a = azimuth.rem_euclid(360.);
    let names = ["北", "东北", "东", "东南", "南", "西南", "西", "西北"];
    // 每个扇区顺时针一侧和逆时针一侧的邻位。
    let clockwise = ["东", "东", "南", "南", "西", "西", "北", "北"];
    let counter = ["西", "北", "北", "东", "东", "南", "南", "西"];
    let sector = (((a + 22.5) / 45.).floor() as usize) % 8;
    let center = sector as f32 * 45.;
    let delta = (a - center + 180.).rem_euclid(360.) - 180.;
    if delta.abs() < 0.05 {
        names[sector].to_owned()
    } else if delta > 0. {
        format!("{}偏{} {:.1}°", names[sector], clockwise[sector], delta)
    } else {
        format!("{}偏{} {:.1}°", names[sector], counter[sector], -delta)
    }
}

/// 太阳卡片主体：罗盘、高度尺、即时读数、精调、跟随天球与主光。返回本帧是否改动。
pub(crate) fn card(ui: &mut Ui, lighting: &mut Lighting) -> bool {
    let mut changed = false;
    let width = ui.available_width();
    let (_, row) = ui.allocate_space(vec2(width, diameter(width)));
    let g = layout(Rect::from_min_size(row.min, vec2(width, diameter(width))));
    changed |= compass_input(ui, g, lighting);
    changed |= elevation_input(ui, g, lighting);
    paint_compass(&ui.painter_at(g.compass), g, lighting);
    paint_elevation(&ui.painter_at(g.ruler), g, lighting);
    if lighting.key == 0. {
        ui.weak("主光已关：点按罗盘或高度尺即开启");
    }
    // 即时读数：报的是世界里的实际方向，不是存盘的相对方位角。
    let actual = lighting.sun_azimuth();
    // 精确数值在下方输入框。每个读数一次排版，窄栏也不拆散标签与角度。
    ui.horizontal(|ui| {
        if lighting.elevation == 90. {
            ui.colored_label(SUN, "太阳在天顶");
            ui.weak("阴影直落");
        } else {
            ui.colored_label(SUN, format!("日照  {}", reading(actual)));
            let shadow = (actual + 180.).rem_euclid(360.);
            ui.colored_label(SHADOW_MARK, format!("阴影  {shadow:.1}°"));
        }
    });
    // 精调：直接输入或拖动，0.1° 步进。
    ui.horizontal_wrapped(|ui| {
        ui.label("方位");
        let mut value = actual;
        if ui
            .add(
                DragValue::new(&mut value)
                    .speed(0.1)
                    .range(0.0..=360.0)
                    .fixed_decimals(1)
                    .suffix("°"),
            )
            .on_hover_text("实际方位，可拖动或直接输入")
            .changed()
        {
            lighting.set_sun_azimuth(value);
            changed = true;
        }
        ui.label("高度");
        let mut value = lighting.elevation;
        if ui
            .add(
                DragValue::new(&mut value)
                    .speed(0.1)
                    .range(0.0..=90.0)
                    .fixed_decimals(1)
                    .suffix("°"),
            )
            .on_hover_text("高度角：0° 地平，90° 天顶")
            .changed()
        {
            lighting.elevation = value;
            changed = true;
        }
    });
    if !lighting.is_studio() {
        ui.horizontal(|ui| {
            let bearing_now = lighting.sun_azimuth();
            if ui
                .checkbox(&mut lighting.linked, "方位跟随天球")
                .on_hover_text("开启后太阳随天球旋转保持相对方位")
                .changed()
            {
                lighting.set_sun_azimuth(bearing_now);
                changed = true;
            }
            if lighting.linked {
                ui.colored_label(SKY, format!("天球 +{:.1}°", lighting.sun_offset()));
            }
        });
    }
    changed |= ui
        .add(parameter(
            "主光倍率",
            Slider::new(&mut lighting.key, 0.0..=8.),
            Ramp::Light,
        ))
        .changed();
    changed |= ui
        .add(parameter(
            "太阳角直径",
            Slider::new(&mut lighting.diameter, 0.1..=30.).suffix("°"),
            Ramp::Amount,
        ))
        .on_hover_text("角直径越大，阴影边缘越柔和")
        .changed();
    changed
}

/// 罗盘：整圈可点拖，点击即定位；拖动用指针的绝对方位，跨 0°/360° 与出界都连续。
fn compass_input(ui: &mut Ui, g: Geometry, lighting: &mut Lighting) -> bool {
    let response = ui
        .interact(
            g.compass,
            ui.id().with("sun-compass"),
            Sense::click_and_drag(),
        )
        .on_hover_text("点按或拖动定方位（北朝上，顺时针）；按住 Shift 用 ←→ 精调 0.1°");
    let mut changed = false;
    // 按下即定位并捕获：不等 6px 拖动阈值，拖出盘外也继续跟随指针。
    if (response.is_pointer_button_down_on() || response.clicked())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let offset = pointer - g.center;
        if offset.length() > DEAD_ZONE {
            let before = lighting.azimuth;
            lighting.set_sun_azimuth(bearing(offset));
            changed |= lighting.azimuth != before || lighting.key == 0.;
        }
    }
    if response.clicked() {
        response.request_focus();
    }
    // 无修饰的 ←→ 被 egui 用来在控件间移动焦点，所以方位精调只在按住 Shift 时接管。
    if response.has_focus() && ui.input(|i| i.modifiers.shift) {
        let (left, right) = ui.input(|i| {
            (
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
            )
        });
        if left || right {
            let before = lighting.azimuth;
            let delta = if right { 0.1 } else { -0.1 };
            lighting.set_sun_azimuth(lighting.sun_azimuth() + delta);
            changed |= lighting.azimuth != before;
        }
    }
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(if response.dragged() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
    }
    if changed && lighting.key == 0. {
        lighting.key = 1.;
    }
    changed
}

/// 高度尺：只改高度，不动方位；点击即定位，拖出上下端夹到 0°/90°。
fn elevation_input(ui: &mut Ui, g: Geometry, lighting: &mut Lighting) -> bool {
    let response = ui
        .interact(
            g.ruler,
            ui.id().with("sun-elevation"),
            Sense::click_and_drag(),
        )
        .on_hover_text(
            "点按或拖动定高度：底端 0° 地平，顶端 90° 天顶；只改高度，不动方位；↑↓ 1°，Shift 0.1°",
        );
    let mut changed = false;
    if (response.is_pointer_button_down_on() || response.clicked())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let before = lighting.elevation;
        lighting.elevation = elevation_at(pointer.y, g.top, g.bottom);
        changed |= lighting.elevation != before || lighting.key == 0.;
    }
    if response.clicked() {
        response.request_focus();
    }
    if response.has_focus() {
        let step = if ui.input(|i| i.modifiers.shift) {
            0.1
        } else {
            1.0
        };
        let (up, down) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
        if up || down {
            let before = lighting.elevation;
            let delta = if up { step } else { -step };
            lighting.elevation = (lighting.elevation + delta).clamp(0., 90.);
            changed |= lighting.elevation != before;
        }
    }
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(if response.dragged() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
    }
    if changed && lighting.key == 0. {
        lighting.key = 1.;
    }
    changed
}

fn paint_compass(painter: &egui::Painter, g: Geometry, lighting: &Lighting) {
    let (center, radius) = (g.center, g.radius);
    painter.rect_filled(g.compass, 14., FACE);
    painter.circle_filled(center, radius, DISC);
    painter.circle_stroke(center, radius, Stroke::new(1.4, RING));
    // 南北 / 东西参考线。
    for axis in [0., 90.] {
        let dir = direction(axis);
        painter.line_segment(
            [center - dir * radius, center + dir * radius],
            Stroke::new(1., GRID),
        );
    }
    // 刻度：5° 细、10° 中、30° 长、90° 主方位。
    for step in 0..72 {
        let dir = direction(step as f32 * 5.);
        let (length, stroke) = if step % 18 == 0 {
            (13., Stroke::new(1.6, TICK_MAJOR))
        } else if step % 6 == 0 {
            (9., Stroke::new(1.2, TICK))
        } else if step % 2 == 0 {
            (6., Stroke::new(1., TICK))
        } else if radius >= 84. {
            (3.5, Stroke::new(1., Color32::from_rgb(62, 72, 88)))
        } else {
            continue;
        };
        painter.line_segment(
            [center + dir * (radius - length), center + dir * radius],
            stroke,
        );
    }
    // 方位字：主方位始终有，间方位只在宽栏出现，避免窄栏拥挤。
    let font = if radius >= 96. { 13. } else { 12. };
    for (angle, text) in [(0., "北"), (90., "东"), (180., "南"), (270., "西")] {
        painter.text(
            center + direction(angle) * (radius - 26.),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(font),
            LABEL,
        );
    }
    if radius >= 92. {
        for (angle, text) in [
            (45., "东北"),
            (135., "东南"),
            (225., "西南"),
            (315., "西北"),
        ] {
            painter.text(
                center + direction(angle) * (radius - 25.),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(10.5),
                LABEL_DIM,
            );
        }
    }
    painter.circle_filled(center, 2.6, RING);
    // 跟随天球时，把天球自身的 0° 标在环上，和太阳的实际方位区分开。
    let offset = lighting.sun_offset();
    if !lighting.is_studio() && lighting.linked {
        let dir = direction(offset);
        let rim = center + dir * radius;
        let tangent = vec2(-dir.y, dir.x);
        painter.line_segment([center + dir * (radius - 15.), rim], Stroke::new(1.2, SKY));
        painter.add(Shape::convex_polygon(
            vec![
                rim + dir * 9.,
                rim + dir + tangent * 5.5,
                rim + dir - tangent * 5.5,
            ],
            SKY,
            Stroke::NONE,
        ));
    }
    // 日照：指向太阳的径向线 + 箭头 + 环上小太阳。阴影：对侧虚线 + 空心影点。
    // 不画半透明大扇区：它会盖住刻度，也让人分不清是在拖盘面还是拖手柄。
    let azimuth = lighting.sun_azimuth();
    let dir = direction(azimuth);
    let handle = center + dir * radius;
    if lighting.elevation < 90. {
        for shape in Shape::dashed_line(
            &[center, center - dir * radius],
            Stroke::new(1.2, SHADOW),
            5.,
            4.,
        ) {
            painter.add(shape);
        }
        let shade = center - dir * radius;
        painter.circle_filled(shade, 5., FACE);
        painter.circle_stroke(shade, 5., Stroke::new(1.4, SHADOW_MARK));
        painter.circle_filled(shade, 2., SHADOW_MARK);
    }
    painter.line_segment([center, handle - dir * 5.], Stroke::new(1.6, SUN_LINE));
    let tangent = vec2(-dir.y, dir.x);
    let tip = handle - dir * 5.;
    painter.add(Shape::convex_polygon(
        vec![
            tip,
            tip - dir * 9. + tangent * 4.5,
            tip - dir * 9. - tangent * 4.5,
        ],
        SUN_LINE,
        Stroke::NONE,
    ));
    // 环上的小太阳手柄：光晕、短芒、亮核。
    painter.circle_filled(
        handle,
        15.,
        Color32::from_rgba_unmultiplied(255, 203, 92, 38),
    );
    for ray in 0..8 {
        let d = direction(ray as f32 * 45.);
        painter.line_segment([handle + d * 9.5, handle + d * 12.5], Stroke::new(1.6, SUN));
    }
    painter.circle_filled(handle, 6.5, SUN);
    painter.circle_filled(handle, 3.6, SUN_CORE);
}

fn paint_elevation(painter: &egui::Painter, g: Geometry, lighting: &Lighting) {
    let ruler = g.ruler;
    painter.rect_filled(ruler, 14., FACE);
    let x = ruler.left() + 14.;
    // 轨道与已到达的高度。
    painter.rect_filled(
        Rect::from_min_max(pos2(x - 4.5, g.top), pos2(x + 4.5, g.bottom)),
        4.5,
        Color32::from_rgb(30, 35, 45),
    );
    let y = elevation_y(lighting.elevation, g.top, g.bottom);
    if y < g.bottom - 0.5 {
        painter.rect_filled(
            Rect::from_min_max(pos2(x - 4.5, y), pos2(x + 4.5, g.bottom)),
            4.5,
            Color32::from_rgb(96, 78, 40),
        );
    }
    for step in 0..=9 {
        let yy = elevation_y(step as f32 * 10., g.top, g.bottom);
        let (length, stroke) = if step % 3 == 0 {
            (9., Stroke::new(1.3, TICK_MAJOR))
        } else {
            (5., Stroke::new(1., TICK))
        };
        painter.line_segment([pos2(x + 5., yy), pos2(x + 5. + length, yy)], stroke);
    }
    for (elevation, text) in [(90., "天顶"), (60., "60°"), (30., "30°"), (0., "地平")] {
        let yy = elevation_y(elevation, g.top, g.bottom);
        painter.text(
            pos2(x + 18., yy),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(11.),
            LABEL,
        );
    }
    // 手柄：水平连线指向轨道，圆点标出当前高度。
    painter.line_segment(
        [pos2(ruler.left() + 3., y), pos2(x - 4.5, y)],
        Stroke::new(1.2, SUN_LINE),
    );
    painter.circle_filled(pos2(x, y), 6.5, SUN);
    painter.circle_filled(pos2(x, y), 3.4, SUN_CORE);
}
