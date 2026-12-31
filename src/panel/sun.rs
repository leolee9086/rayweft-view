//! 可拖拽日照盘：把环境主光（太阳与阴影）的方位角、高度角画成一个倾斜的半球盘面。
//! 盘面只对应 `Lighting` 里已有的方位、高度和天球旋转，不引入时间、日期或地理位置。
use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, vec2};
use rayweft_view::environment::Lighting;

/// 水平面纵深在盘面上的压缩：把地平圈压成地平椭圆。1 是正俯视。
const TILT: f32 = 0.72;
/// 盘面四周留给天顶、地平与四个方位字的空间（逻辑点）。
const MARGIN: f32 = 30.;
/// 盘面半径上限；窗口更宽时不把盘子拉得过大。
const MAX_RADIUS: f32 = 112.;
/// 盘面半径下限；很窄的窗口仍能点中。
const MIN_RADIUS: f32 = 40.;

const DIAL_BG: Color32 = Color32::from_rgb(22, 25, 32);
const DOME: Color32 = Color32::from_rgb(32, 37, 46);
const DOME_HIGH: Color32 = Color32::from_rgb(41, 47, 58);
const TRACK: Color32 = Color32::from_rgb(78, 90, 108);
const GRID: Color32 = Color32::from_rgb(52, 60, 74);
const HORIZON: Color32 = Color32::from_rgb(126, 142, 164);
const TEXT: Color32 = Color32::from_rgb(168, 182, 200);
const SUN: Color32 = Color32::from_rgb(255, 203, 92);
const SUN_CORE: Color32 = Color32::from_rgb(255, 243, 206);
const SUN_LINE: Color32 = Color32::from_rgb(206, 160, 70);

/// 沿椭圆半径线性划分 90°，低角度日光不挤在边缘几个像素里。
pub(crate) fn project(azimuth: f32, elevation: f32, radius: f32) -> egui::Vec2 {
    let (s, c) = azimuth.to_radians().sin_cos();
    let distance = radius * (1. - elevation / 90.);
    vec2(distance * s, -distance * TILT * c)
}

/// 把盘面上的点还原成（实际方位角, 高度角）。椭圆外贴回地平，圆心即天顶。
pub(crate) fn unproject(point: egui::Vec2, radius: f32) -> (f32, f32) {
    let depth = -point.y / TILT;
    let r = point.x.hypot(depth);
    let azimuth = point.x.atan2(depth).to_degrees().rem_euclid(360.);
    let elevation = 90. * (1. - (r / radius).clamp(0., 1.));
    (azimuth, elevation)
}

/// 方位角的中文读法：北 0°、东 90°、南 180°、西 270°，扇区内再报偏离主方位的角度。
pub(crate) fn compass(azimuth: f32) -> String {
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

fn radius_for(ui: &Ui) -> f32 {
    (ui.available_width() * 0.5 - MARGIN).clamp(MIN_RADIUS, MAX_RADIUS)
}

/// 可拖拽的日照盘：写回 `Lighting` 的实际方位与高度。返回本帧是否改动。
/// 拖动落在盘面坐标系里（已经包含跟随天球时的旋转偏移），所以小太阳总是跟着指针。
pub(crate) fn dial(ui: &mut Ui, lighting: &mut Lighting) -> bool {
    let radius = radius_for(ui);
    let side = 2. * (radius + MARGIN);
    let (rect, response) = ui
        .vertical_centered(|ui| ui.allocate_exact_size(vec2(side, side), Sense::click_and_drag()))
        .inner;
    let response = response.on_hover_text(
        "按住小太阳拖动：绕圆心改方位，向圆心拉升高；椭圆边缘是地平 0°，圆心是天顶 90°。",
    );
    let center = rect.center();
    let mut changed = false;
    if (response.clicked() || response.dragged())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let (azimuth, elevation) = unproject(pointer - center, radius);
        let before = (lighting.azimuth, lighting.elevation, lighting.key);
        if elevation < 90. {
            lighting.set_sun_azimuth(azimuth);
        }
        lighting.elevation = elevation;
        if lighting.key == 0. {
            lighting.key = 1.;
        }
        changed = (lighting.azimuth, lighting.elevation, lighting.key) != before;
    }
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(if response.dragged() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
    }
    paint(
        &ui.painter_at(rect),
        center,
        radius,
        lighting.sun_azimuth(),
        lighting.elevation,
    );
    changed
}

/// 等高圈：高度固定时一整圈方位在盘面上的投影。
fn ring(center: Pos2, radius: f32, elevation: f32, steps: usize) -> Vec<Pos2> {
    (0..steps)
        .map(|i| center + project(i as f32 * 360. / steps as f32, elevation, radius))
        .collect()
}

fn paint(painter: &egui::Painter, center: Pos2, radius: f32, azimuth: f32, elevation: f32) {
    let side = 2. * (radius + MARGIN);
    painter.rect_filled(
        Rect::from_center_size(center, vec2(side, side)),
        12.,
        DIAL_BG,
    );
    // 圆形轨道：外圈 15° 一刻，八主方位刻长一些。
    painter.circle_stroke(center, radius, Stroke::new(1.4, TRACK));
    for step in 0..24 {
        let (sin, cos) = (step as f32 * 15.).to_radians().sin_cos();
        let dir = vec2(sin, -cos);
        let inner = radius - if step % 3 == 0 { 9. } else { 5. };
        painter.line_segment(
            [center + dir * inner, center + dir * radius],
            Stroke::new(1., TRACK),
        );
    }
    // 暗球：地平椭圆填成半球，靠天顶的一圈略亮，像被顶光照着的球顶。
    painter.add(Shape::convex_polygon(
        ring(center, radius, 0., 64),
        DOME,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        ring(center, radius, 42., 64),
        DOME_HIGH,
        Stroke::NONE,
    ));
    // 30°、60° 等高圈与八条方位辐线。
    for level in [30., 60.] {
        painter.add(Shape::closed_line(
            ring(center, radius, level, 64),
            Stroke::new(1., GRID),
        ));
    }
    for step in 0..8 {
        let edge = center + project(step as f32 * 45., 0., radius);
        painter.line_segment([center, edge], Stroke::new(1., GRID));
    }
    // 地平椭圆。
    let mut horizon = ring(center, radius, 0., 72);
    let first = horizon[0];
    horizon.push(first);
    painter.add(Shape::line(horizon, Stroke::new(1.6, HORIZON)));
    // 方位字、天顶与地平。
    for (offset, label, size) in [
        (vec2(0., -radius - 14.), "北", 13.),
        (vec2(0., radius + 14.), "南", 13.),
        (vec2(0., 0.), "90°", 11.),
        (vec2(0., radius * TILT + 9.), "0°", 11.),
        (vec2(radius + 15., 0.), "东", 13.),
        (vec2(-radius - 15., 0.), "西", 13.),
    ] {
        let _ = painter.text(
            center + offset,
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(size),
            TEXT,
        );
    }
    // 小太阳手柄：地平落点、高度线与带光晕和短芒的太阳。
    let foot = center + project(azimuth, 0., radius);
    let sun = center + project(azimuth, elevation, radius);
    painter.line_segment([center, foot], Stroke::new(1.2, TRACK));
    painter.line_segment([foot, sun], Stroke::new(1.6, SUN_LINE));
    painter.circle_filled(foot, 2.6, HORIZON);
    painter.circle_filled(sun, 15., Color32::from_rgba_unmultiplied(255, 203, 92, 44));
    for ray in 0..8 {
        let (sin, cos) = (ray as f32 * 45.).to_radians().sin_cos();
        let dir = vec2(sin, -cos);
        painter.line_segment([sun + dir * 10., sun + dir * 13.5], Stroke::new(1.6, SUN));
    }
    painter.circle_filled(sun, 7.5, SUN);
    painter.circle_filled(sun, 4.2, SUN_CORE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, FullOutput, Modifiers, PointerButton, RawInput, Shape};

    fn lighting() -> Lighting {
        let dir = tempfile::tempdir_in("target").expect("临时目录");
        let path = dir.path().join("日照盘测试.exr");
        image::Rgb32FImage::from_fn(4, 2, |x, y| {
            image::Rgb([0.25 + x as f32, 0.5 + y as f32, 1.])
        })
        .save(&path)
        .expect("写入测试 HDR");
        let map = rayweft_view::environment::Panorama::load(&path).expect("读取测试 HDR");
        Lighting::new(map)
    }

    fn frame(ctx: &Context, events: Vec<Event>, draw: impl FnMut(&mut Ui)) -> FullOutput {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(360., 640.))),
            events,
            ..Default::default()
        };
        crate::ui_frame::run(ctx, raw, draw)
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

    fn dial_rect(out: &FullOutput) -> Rect {
        shapes(out)
            .into_iter()
            .find_map(|s| match s {
                Shape::Rect(r) if r.fill == DIAL_BG => Some(r.rect),
                _ => None,
            })
            .expect("未绘制日照盘底板")
    }

    fn sun_handle(out: &FullOutput) -> Pos2 {
        shapes(out)
            .into_iter()
            .find_map(|s| match s {
                Shape::Circle(c) if c.fill == SUN => Some(c.center),
                _ => None,
            })
            .expect("未绘制小太阳")
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        }
    }

    #[test]
    fn projection_round_trips_every_azimuth_and_elevation() {
        for azimuth in (0..360).step_by(15) {
            for elevation in (0..90).step_by(5) {
                let point = project(azimuth as f32, elevation as f32, 100.);
                let (a, e) = unproject(point, 100.);
                let off = (a - azimuth as f32).abs();
                assert!(off < 0.05 || off > 359.95, "{azimuth} → {a}");
                assert!((e - elevation as f32).abs() < 0.05, "{elevation} → {e}");
            }
        }
        // 天顶收在圆心；椭圆外贴回地平，方位仍按指针方向给出。
        assert!((unproject(vec2(0., 0.), 100.).1 - 90.).abs() < 1e-3);
        let (a, e) = unproject(vec2(100., 0.), 100.);
        assert!((a - 90.).abs() < 1e-3 && e.abs() < 1e-3, "{a} {e}");
        let (a, e) = unproject(vec2(0., 100.), 100.);
        assert!((a - 180.).abs() < 1e-3 && e.abs() < 1e-3, "{a} {e}");
        // 北在盘面上方、东在右方。
        assert!(project(0., 0., 100.).y < 0. && project(90., 0., 100.).x > 0.);
    }

    #[test]
    fn compass_reads_the_eight_directions_and_their_offsets() {
        for (azimuth, expect) in [
            (0., "北"),
            (45., "东北"),
            (90., "东"),
            (180., "南"),
            (270., "西"),
            (315., "西北"),
            (360., "北"),
            (10., "北偏东 10.0°"),
            (350., "北偏西 10.0°"),
            (100., "东偏南 10.0°"),
            (55., "东北偏东 10.0°"),
            (260., "西偏南 10.0°"),
        ] {
            assert_eq!(compass(azimuth), expect, "{azimuth}°");
        }
    }

    #[test]
    fn drag_writes_the_actual_world_direction_back_into_the_lighting() {
        let ctx = super::super::ui_context();
        let mut l = lighting();
        l.yaw = 55.;
        l.azimuth = 315.;
        l.elevation = 45.;
        l.linked = true;
        // 光照和改动标记都由调用方传入，闭包不独占它们，测试才能边画边读回。
        let draw = |l: &mut Lighting, changed: &mut bool, events: Vec<Event>| {
            frame(&ctx, events, |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    *changed |= dial(ui, &mut *l);
                });
            })
        };
        let mut changed = false;
        draw(&mut l, &mut changed, vec![]); // 首次布局。
        let out = draw(&mut l, &mut changed, vec![]);
        let rect = dial_rect(&out);
        let radius = rect.width() * 0.5 - MARGIN;
        let center = rect.center();
        // 小太阳此刻画在实际方位 10°、高度 45°（方位角 315° + 天球旋转 55°）。
        assert!(sun_handle(&out).distance(center + project(10., 45., radius)) < 0.5);
        // 把它拖到实际方位 100°、高度 30°。
        let target = center + project(100., 30., radius);
        changed = false;
        draw(&mut l, &mut changed, vec![Event::PointerMoved(target)]);
        draw(&mut l, &mut changed, vec![button(target, true)]);
        draw(&mut l, &mut changed, vec![]);
        draw(&mut l, &mut changed, vec![button(target, false)]);
        assert!(changed, "拖动没有改动光照");
        assert_eq!(l.key, 1.);
        assert!((l.sun_azimuth() - 100.).abs() < 1.5, "{}", l.sun_azimuth());
        assert!((l.elevation - 30.).abs() < 1.5, "{}", l.elevation);
        // 跟随天球时存的是相对方位角：实际 100° − 天球旋转 55° = 45°。
        assert!((l.azimuth - 45.).abs() < 1.5, "{}", l.azimuth);
        // 存回去的值仍在面板与存档共用的取值域里，能直接提交。
        assert!(l.validate().is_ok());
        // 下一次重绘时小太阳就在新的位置。
        let out = draw(&mut l, &mut changed, vec![]);
        assert!(sun_handle(&out).distance(target) < 1.5);
    }

    #[test]
    fn studio_drag_is_editable_without_an_external_map() {
        let ctx = super::super::ui_context();
        let mut light = Lighting::studio();
        let mut draw = |events| {
            frame(&ctx, events, |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    dial(ui, &mut light);
                });
            })
        };
        draw(vec![]);
        let out = draw(vec![]);
        let rect = dial_rect(&out);
        let r = rect.width() * 0.5 - MARGIN;
        let from = sun_handle(&out);
        let to = rect.center() + project(125., 35., r);
        draw(vec![Event::PointerMoved(from), button(from, true)]);
        draw(vec![Event::PointerMoved(to)]);
        draw(vec![button(to, false)]);
        assert!((light.sun_azimuth() - 125.).abs() < 1.);
        assert!((light.elevation - 35.).abs() < 1.);
    }
}
