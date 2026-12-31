//! 太阳罗盘 / 高度尺 / 色温控件的原生 egui 交互单测：只往 egui 帧里注入事件，
//! 不依赖桌面焦点、不发送系统键鼠输入，也不编译渲染后端。
use super::*;
use egui::{Context, Event, FullOutput, Modifiers, PointerButton, Pos2, Rect, Shape, Ui, vec2};

fn frame(
    ctx: &Context,
    width: f32,
    events: Vec<Event>,
    mut draw: impl FnMut(&mut Ui),
) -> FullOutput {
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 720.))),
        events,
        ..Default::default()
    };
    crate::ui_frame::run(ctx, raw, |root| tool_panel(root, &mut draw))
}

fn flatten<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
    match shape {
        Shape::Vec(group) => {
            for s in group {
                flatten(s, out);
            }
        }
        other => out.push(other),
    }
}

fn shapes(out: &FullOutput) -> Vec<&Shape> {
    let mut found = Vec::new();
    for s in &out.shapes {
        flatten(&s.shape, &mut found);
    }
    found
}

fn text_of(s: &Shape) -> Option<&str> {
    match s {
        Shape::Text(t) => Some(t.galley.text()),
        _ => None,
    }
}

/// 精确匹配一段文字（读数行里也含角度，不能只用 contains）。
fn label(out: &FullOutput, text: &str) -> Rect {
    shapes(out)
        .into_iter()
        .find_map(|s| match text_of(s) {
            Some(t) if t.trim() == text => match s {
                Shape::Text(t) => Some(t.visual_bounding_rect()),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_else(|| panic!("未绘制文字：{text}"))
}

fn has_label(out: &FullOutput, text: &str) -> bool {
    shapes(out)
        .into_iter()
        .any(|s| text_of(s).is_some_and(|t| t.contains(text)))
}

/// 罗盘盘面是唯一的正方形 FACE 矩形。
fn compass(out: &FullOutput) -> sun::Geometry {
    let face = shapes(out)
        .into_iter()
        .find_map(|s| match s {
            Shape::Rect(r)
                if r.fill == sun::FACE && (r.rect.width() - r.rect.height()).abs() < 0.5 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("未绘制罗盘盘面");
    let row = Rect::from_min_size(
        face.min,
        vec2(face.width() + sun::RULER + sun::GAP, face.height()),
    );
    sun::layout(row)
}

/// 罗盘环上的小太阳（暖色实心圆，x 在罗盘内）；高度尺的圆点在同一行右侧。
fn sun_handle(out: &FullOutput, g: sun::Geometry) -> Pos2 {
    shapes(out)
        .into_iter()
        .find_map(|s| match s {
            Shape::Circle(c) if c.fill == sun::SUN && c.center.x < g.compass.right() => {
                Some(c.center)
            }
            _ => None,
        })
        .expect("未绘制环上小太阳")
}

fn elevation_knob(out: &FullOutput, g: sun::Geometry) -> Pos2 {
    shapes(out)
        .into_iter()
        .find_map(|s| match s {
            Shape::Circle(c) if c.fill == sun::SUN && c.center.x > g.compass.right() => {
                Some(c.center)
            }
            _ => None,
        })
        .expect("未绘制高度尺手柄")
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::default(),
    }
}

fn key(key: egui::Key, shift: bool) -> Event {
    let modifiers = Modifiers {
        shift,
        ..Default::default()
    };
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn enter() -> Event {
    key(egui::Key::Enter, false)
}

fn studio() -> Lighting {
    let mut l = Lighting::studio();
    l.yaw = 0.;
    l.linked = false;
    l.azimuth = 300.;
    l.elevation = 30.;
    l.key = 0.;
    l
}

#[test]
fn compass_click_and_drag_track_the_angle_across_north_and_outside() {
    let ctx = ui_context();
    let mut l = studio();
    let mut changed = false;
    let draw = |l: &mut Lighting, changed: &mut bool, events: Vec<Event>| {
        frame(&ctx, 360., events, |ui| *changed |= sun::card(ui, l))
    };
    draw(&mut l, &mut changed, vec![]);
    let out = draw(&mut l, &mut changed, vec![]);
    let g = compass(&out);
    // 盘面北朝上、东朝右。
    for (angle, axis) in [
        (0., vec2(0., -1.)),
        (90., vec2(1., 0.)),
        (180., vec2(0., 1.)),
        (270., vec2(-1., 0.)),
    ] {
        assert!((sun::direction(angle) - axis).length() < 1e-5);
        assert!((sun::bearing(axis) - angle).abs() < 1e-4);
    }
    assert!(g.compass.width() >= 128.);
    // 点击即定位：点到 100° 就落在 100°。
    let at = g.center + sun::direction(100.) * g.radius;
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    assert!(changed, "点击罗盘没有改动光照");
    assert!((l.sun_azimuth() - 100.).abs() < 1., "{}", l.sun_azimuth());
    assert_eq!(l.key, 1., "拖动罗盘应开启主光");
    assert!((l.elevation - 30.).abs() < 1e-3, "罗盘不得改高度");
    // 拖动捕获：按住后指针的绝对方位就是新方位，跨 0°/360° 不跳变。
    let start = g.center + sun::direction(350.) * g.radius;
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    for (azimuth, expect) in [(352., 352.), (359., 359.), (1., 1.), (4., 4.)] {
        let to = g.center + sun::direction(azimuth) * g.radius;
        draw(&mut l, &mut changed, vec![Event::PointerMoved(to)]);
        assert!(
            (l.sun_azimuth() - expect).abs() < 1.,
            "{azimuth}° → {}",
            l.sun_azimuth()
        );
    }
    // 出界：拖到盘外仍按指针方向定方位（不会被夹回上一次位置）。
    let outside = g.center + sun::direction(45.) * (g.radius * 2.5);
    draw(&mut l, &mut changed, vec![Event::PointerMoved(outside)]);
    assert!((l.sun_azimuth() - 45.).abs() < 1., "{}", l.sun_azimuth());
    draw(&mut l, &mut changed, vec![button(outside, false)]);
    // 圆心死区：点正中心不改方位。
    let before = l.sun_azimuth();
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(g.center), button(g.center, true)],
    );
    draw(&mut l, &mut changed, vec![button(g.center, false)]);
    assert!((l.sun_azimuth() - before).abs() < 1e-3);
    assert!(l.validate().is_ok());
}

#[test]
fn press_on_current_direction_enables_sun_but_center_does_not() {
    let ctx = ui_context();
    let mut l = studio();
    l.azimuth = 0.;
    l.elevation = 90.;
    let draw = |l: &mut Lighting, events| {
        frame(&ctx, 320., events, |ui| {
            sun::card(ui, l);
        })
    };
    draw(&mut l, vec![]);
    let out = draw(&mut l, vec![]);
    let g = compass(&out);
    for (p, key) in [(g.center, 0.), (sun_handle(&out, g), 1.)] {
        draw(&mut l, vec![Event::PointerMoved(p), button(p, true)]);
        assert_eq!(l.key, key);
        draw(&mut l, vec![button(p, false)]);
    }
    let east = g.center + sun::direction(90.) * g.radius;
    draw(&mut l, vec![Event::PointerMoved(east), button(east, true)]);
    assert!((l.sun_azimuth() - 90.).abs() < 0.1);
    assert_eq!(l.elevation, 90.);
    let out = draw(&mut l, vec![button(east, false)]);
    assert!(has_label(&out, "阴影直落"));
}

#[test]
fn elevation_scale_only_changes_height_and_clamps_outside() {
    let ctx = ui_context();
    let mut l = studio();
    l.azimuth = 200.;
    l.elevation = 45.;
    let mut changed = false;
    let draw = |l: &mut Lighting, changed: &mut bool, events: Vec<Event>| {
        frame(&ctx, 360., events, |ui| *changed |= sun::card(ui, l))
    };
    draw(&mut l, &mut changed, vec![]);
    let out = draw(&mut l, &mut changed, vec![]);
    let g = compass(&out);
    // 手柄画在 45° 的高度上。
    let knob = elevation_knob(&out, g);
    assert!((knob.y - sun::elevation_y(45., g.top, g.bottom)).abs() < 0.6);
    // 点高度尺 30° 处：只改高度。
    let x = g.ruler.center().x;
    let at = egui::pos2(x, sun::elevation_y(30., g.top, g.bottom));
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    assert!((l.elevation - 30.).abs() < 0.6, "{}", l.elevation);
    assert!((l.sun_azimuth() - 200.).abs() < 1e-3, "高度尺不得跳方位");
    assert_eq!(l.key, 1.);
    // 拖到天顶以上夹到 90°，拖到地平以下夹到 0°。
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    let above = egui::pos2(x, g.top - 60.);
    draw(&mut l, &mut changed, vec![Event::PointerMoved(above)]);
    assert_eq!(l.elevation, 90.);
    let below = egui::pos2(x, g.bottom + 60.);
    draw(&mut l, &mut changed, vec![Event::PointerMoved(below)]);
    assert_eq!(l.elevation, 0.);
    draw(&mut l, &mut changed, vec![button(below, false)]);
    assert!((l.sun_azimuth() - 200.).abs() < 1e-3);
    assert!(l.validate().is_ok());
}

#[test]
fn compass_follows_the_sky_and_drag_writes_the_relative_azimuth() {
    let ctx = ui_context();
    let mut l = Lighting::studio();
    l.yaw = 55.;
    l.azimuth = 315.;
    l.elevation = 45.;
    l.linked = true;
    let mut changed = false;
    let draw = |l: &mut Lighting, changed: &mut bool, events: Vec<Event>| {
        frame(&ctx, 360., events, |ui| *changed |= sun::card(ui, l))
    };
    draw(&mut l, &mut changed, vec![]);
    let out = draw(&mut l, &mut changed, vec![]);
    let g = compass(&out);
    // 存盘的是相对 315°，天球转 55°，小太阳实际画在 10°。
    assert!((l.sun_azimuth() - 10.).abs() < 1e-3);
    assert!(sun_handle(&out, g).distance(g.center + sun::direction(10.) * g.radius) < 0.6);
    // 拖到实际 100°：存回相对 45°。
    let from = sun_handle(&out, g);
    let to = g.center + sun::direction(100.) * g.radius;
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(from), button(from, true)],
    );
    draw(&mut l, &mut changed, vec![Event::PointerMoved(to)]);
    draw(&mut l, &mut changed, vec![button(to, false)]);
    assert!((l.sun_azimuth() - 100.).abs() < 1., "{}", l.sun_azimuth());
    assert!((l.azimuth - 45.).abs() < 1., "{}", l.azimuth);
    // 天球继续旋转，实际方位跟着走。
    l.yaw = 120.;
    let out = draw(&mut l, &mut changed, vec![]);
    let g = compass(&out);
    assert!((l.sun_azimuth() - 165.).abs() < 1e-3);
    assert!(sun_handle(&out, g).distance(g.center + sun::direction(165.) * g.radius) < 0.6);
    assert!(l.validate().is_ok());
}

#[test]
fn fine_tune_fields_and_arrow_keys_commit_exact_values() {
    let ctx = ui_context();
    let mut l = studio();
    let mut changed = false;
    let draw = |l: &mut Lighting, changed: &mut bool, events: Vec<Event>| {
        frame(&ctx, 360., events, |ui| *changed |= sun::card(ui, l))
    };
    draw(&mut l, &mut changed, vec![]);
    let out = draw(&mut l, &mut changed, vec![]);
    // 直接键入实际方位 123.5°。
    let at = label(&out, "300.0").center();
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    draw(&mut l, &mut changed, vec![Event::Text("123.5".into())]);
    draw(&mut l, &mut changed, vec![enter()]);
    assert!(
        (l.sun_azimuth() - 123.5).abs() < 0.05,
        "{}",
        l.sun_azimuth()
    );
    // 高度同样可键入。
    let out = draw(&mut l, &mut changed, vec![]);
    let at = label(&out, "30.0").center();
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    draw(&mut l, &mut changed, vec![Event::Text("12.5".into())]);
    draw(&mut l, &mut changed, vec![enter()]);
    assert!((l.elevation - 12.5).abs() < 0.05, "{}", l.elevation);
    // 点中罗盘后键盘精调：egui 把无修饰的 ←→ 拿去移动焦点，所以方位用 Shift+←→
    // （0.1°）；↑↓ 是 1°，按住 Shift 变 0.1°。修饰键状态来自 ModifiersChanged。
    let out = draw(&mut l, &mut changed, vec![]);
    let g = compass(&out);
    let at = g.center + sun::direction(123.5) * g.radius;
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    let start = l.sun_azimuth();
    draw(
        &mut l,
        &mut changed,
        vec![Event::ModifiersChanged(Modifiers::SHIFT)],
    );
    draw(&mut l, &mut changed, vec![key(egui::Key::ArrowRight, true)]);
    assert!(
        (l.sun_azimuth() - (start + 0.1)).abs() < 0.05,
        "{}",
        l.sun_azimuth()
    );
    draw(&mut l, &mut changed, vec![key(egui::Key::ArrowLeft, true)]);
    assert!(
        (l.sun_azimuth() - start).abs() < 0.05,
        "{}",
        l.sun_azimuth()
    );
    draw(
        &mut l,
        &mut changed,
        vec![Event::ModifiersChanged(Modifiers::default())],
    );
    // 高度尺自己获得焦点后：↑↓ 为 1°，按住 Shift 为 0.1°。
    let out = draw(&mut l, &mut changed, vec![]);
    let g = compass(&out);
    let at = egui::pos2(
        g.ruler.center().x,
        sun::elevation_y(l.elevation, g.top, g.bottom),
    );
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    let base = l.elevation;
    draw(&mut l, &mut changed, vec![key(egui::Key::ArrowUp, false)]);
    assert!((l.elevation - (base + 1.)).abs() < 0.05, "{}", l.elevation);
    draw(
        &mut l,
        &mut changed,
        vec![Event::ModifiersChanged(Modifiers::SHIFT)],
    );
    draw(&mut l, &mut changed, vec![key(egui::Key::ArrowDown, true)]);
    assert!((l.elevation - (base + 0.9)).abs() < 0.05, "{}", l.elevation);
    draw(
        &mut l,
        &mut changed,
        vec![Event::ModifiersChanged(Modifiers::default())],
    );
    assert!(l.validate().is_ok());
}

#[test]
fn temperature_rows_toggle_presets_and_stay_independent() {
    let ctx = ui_context();
    let mut l = Lighting::studio();
    l.sun_kelvin = None;
    l.environment_kelvin = None;
    let mut changed = false;
    let draw = |l: &mut Lighting, changed: &mut bool, events: Vec<Event>| {
        frame(&ctx, 360., events, |ui| {
            *changed |= temperature::card(ui, l)
        })
    };
    draw(&mut l, &mut changed, vec![]);
    let out = draw(&mut l, &mut changed, vec![]);
    // 未开启：原色，两条色带都显示「原色」。
    assert!(l.sun_kelvin.is_none() && l.environment_kelvin.is_none());
    assert_eq!(
        shapes(&out)
            .into_iter()
            .filter(|s| text_of(s) == Some("原色"))
            .count(),
        2
    );
    // 只开启太阳：预设 5500 K，环境仍是原色。
    let at = label(&out, "太阳").center();
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    assert_eq!(l.sun_kelvin, Some(temperature::SUN_PRESET));
    assert_eq!(l.sun_kelvin, Some(5500.));
    assert_eq!(l.environment_kelvin, None);
    // 再开启环境：预设 6500 K（无偏色），太阳保持 5500 K。
    let out = draw(&mut l, &mut changed, vec![]);
    let at = label(&out, "环境").center();
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    assert_eq!(l.environment_kelvin, Some(6500.));
    assert_eq!(l.sun_kelvin, Some(5500.));
    // 拖太阳的色带到左端：只改太阳，按 10 K 取整。
    let out = draw(&mut l, &mut changed, vec![]);
    let band = shapes(&out)
        .into_iter()
        .find_map(|s| match s {
            Shape::Rect(r)
                if r.fill == temperature::BAND && (r.rect.height() - 26.).abs() < 0.6 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("未绘制色带");
    let left = egui::pos2(band.left(), band.center().y);
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(left), button(left, true)],
    );
    assert_eq!(l.sun_kelvin, Some(temperature::MIN), "色带按下即生效");
    draw(&mut l, &mut changed, vec![button(left, false)]);
    let sun = l.sun_kelvin.unwrap();
    assert!((sun - temperature::MIN).abs() < 20., "{sun}");
    assert_eq!(sun % 10., 0.);
    assert_eq!(l.environment_kelvin, Some(6500.));
    // 拖到右端夹到 15000 K。
    let right = egui::pos2(band.right() + 40., band.center().y);
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(left), button(left, true)],
    );
    draw(&mut l, &mut changed, vec![Event::PointerMoved(right)]);
    draw(&mut l, &mut changed, vec![button(right, false)]);
    assert_eq!(l.sun_kelvin, Some(temperature::MAX));
    // 复位回到默认 5500 K。
    let out = draw(&mut l, &mut changed, vec![]);
    let reset = label(&out, "复位").center();
    // 两行各有一个「复位」，点上面那个（太阳）。
    let reset = shapes(&out)
        .into_iter()
        .filter_map(|s| match text_of(s) {
            Some("复位") => match s {
                Shape::Text(t) => Some(t.visual_bounding_rect().center()),
                _ => None,
            },
            _ => None,
        })
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap_or(reset);
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(reset), button(reset, true)],
    );
    draw(&mut l, &mut changed, vec![button(reset, false)]);
    assert_eq!(l.sun_kelvin, Some(5500.));
    // 直接键入 4200 K。
    let out = draw(&mut l, &mut changed, vec![]);
    let at = label(&out, "5500").center();
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    draw(&mut l, &mut changed, vec![Event::Text("4200".into())]);
    draw(&mut l, &mut changed, vec![enter()]);
    assert_eq!(l.sun_kelvin, Some(4200.));
    assert_eq!(l.environment_kelvin, Some(6500.));
    // 关掉太阳色温 = 原色复位，环境不受影响。
    let out = draw(&mut l, &mut changed, vec![]);
    let at = label(&out, "太阳").center();
    draw(
        &mut l,
        &mut changed,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    draw(&mut l, &mut changed, vec![button(at, false)]);
    assert_eq!(l.sun_kelvin, None);
    assert_eq!(l.environment_kelvin, Some(6500.));
    assert!(l.validate().is_ok());
}

#[test]
fn kelvin_band_is_warm_on_the_left_and_cool_on_the_right() {
    let warm = temperature::blackbody(1000.);
    let neutral = temperature::blackbody(6500.);
    let cool = temperature::blackbody(15000.);
    assert!(warm.r() > warm.b() + 120, "{warm:?}");
    assert!(cool.b() > cool.r() + 40, "{cool:?}");
    assert!(
        neutral.r() > 240 && neutral.g() > 240 && neutral.b() > 235,
        "{neutral:?}"
    );
    assert!((temperature::position(6500.) - 0.392).abs() < 0.01);
    assert_eq!(temperature::kelvin_at(0.), temperature::MIN);
    assert_eq!(temperature::kelvin_at(1.), temperature::MAX);
    for k in [1000., 3000., 5500., 6500., 12000., 15000.] {
        assert!((temperature::kelvin_at(temperature::position(k)) - k).abs() < 0.01);
    }
}

#[test]
fn narrow_column_keeps_dial_ruler_and_fields_inside_the_panel() {
    let ctx = ui_context();
    for width in [300., 360., 640.] {
        let mut l = studio();
        let draw = |l: &mut Lighting, events: Vec<Event>| {
            frame(&ctx, width, events, |ui| {
                sun::card(ui, l);
                temperature::card(ui, l);
            })
        };
        draw(&mut l, vec![]);
        let out = draw(&mut l, vec![]);
        let g = compass(&out);
        // 罗盘与高度尺相邻、等高，都在可用宽度内。
        assert!((g.compass.height() - g.ruler.height()).abs() < 0.5);
        assert!((g.ruler.left() - g.compass.right() - sun::GAP).abs() < 0.5);
        assert!(g.ruler.right() <= width - 12., "{width}: {:?}", g.ruler);
        assert!(g.compass.width() >= 128. && g.compass.width() <= 300. + 1.);
        // 任何文字都不能越出面板。
        for s in shapes(&out) {
            if let Shape::Text(t) = s {
                let r = t.visual_bounding_rect();
                if !r.is_finite() || t.galley.text().trim().is_empty() {
                    continue;
                }
                assert!(
                    r.left() >= 0. && r.right() <= width,
                    "{width}: {r:?} {}",
                    t.galley.text()
                );
            }
        }
        // 方位/高度的精调输入仍在。
        assert!(has_label(&out, "方位"));
        assert!(has_label(&out, "高度"));
        assert!(has_label(&out, "太阳"));
        assert!(has_label(&out, "环境"));
    }
}
