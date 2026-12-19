//! 三维世界轴和双轴平面。按下后固定投影与约束，鼠标采样始终相对按下点。
use super::{Action, Editor};
use crate::input::Gesture;
use egui::{Color32 as C, Pos2, Shape, Stroke, Vec2};
use glam::Vec3;
use rayweft_view::camera::Orbit;
use rayweft_view::gizmos::{HandleSpec, Mode, Shape3 as Handle};
use std::sync::Arc;
use winit::event::WindowEvent as E;
#[derive(Clone, Copy)]
struct Frame {
    cam: Orbit,
    center: Pos2,
    f: f32,
    origin: Vec3,
}
impl Frame {
    /// 先画指示图，后画可拖动手柄；只有手柄参与命中测试。
    fn light(self, g: &egui::Painter, c: &super::lights::Controls) {
        let Some((pose, web)) = &c.drawing else {
            return;
        };
        let point = pose.w_axis.truncate();
        let Some(center) = self.project(point) else {
            return;
        };
        let z = -(self.cam.rotation().conjugate() * (point - self.cam.eye())).z;
        let unit = z / self.f;
        let color = c.color();
        g.circle_stroke(center, 8., Stroke::new(3., C::BLACK));
        g.circle_stroke(center, 8., Stroke::new(1.7, color));
        if !c.show_web || web.curves.is_empty() {
            return;
        }
        // 距离随投影比例变化，远处仍能辨认形状，近处也不会跨过相机平面。
        let radius = (unit * 156.).min(z * 0.75);
        let project = |v| self.project(point + pose.transform_vector3(v) * radius);
        for (i, line) in web.curves.iter().enumerate() {
            let points: Vec<_> = line.iter().filter_map(|&v| project(v)).collect();
            let stroke = if i == 0 {
                Stroke::new(1.8, color)
            } else {
                Stroke::new(0.9, C::from_rgba_unmultiplied(139, 215, 244, 176))
            };
            g.add(Shape::line(points, stroke));
        }
        if let Some(tip) = project(Vec3::NEG_Z) {
            g.line_segment([center, tip], Stroke::new(1., color));
            g.circle_filled(tip, 2.5, color);
        }
    }
    fn project(self, p: Vec3) -> Option<Pos2> {
        let v = self.cam.rotation().conjugate() * (p - self.cam.eye());
        if v.z >= -1e-6 {
            return None;
        }
        let s = self.center + Vec2::new(v.x, -v.y) * (self.f / -v.z);
        s.is_finite().then_some(s)
    }
    fn ray(self, p: Pos2) -> Vec3 {
        let d = (p - self.center) / self.f;
        self.cam.rotation() * Vec3::new(d.x, -d.y, -1.).normalize()
    }
    // 轴取视线与轴的最近点；面取射线交点；中心使用经过原点的屏幕平行面。
    fn point(self, h: Handle, p: Pos2) -> Option<Vec3> {
        let r = self.ray(p);
        let o = self.origin - self.cam.eye();
        let n = match h {
            Handle::Arrow(axis) | Handle::Scale(axis) => {
                let a = Vec3::from(axis);
                let c = a.dot(r);
                let d = 1. - c * c;
                if d < 0.0025 {
                    return None;
                }
                let t = (r.dot(o) - c * a.dot(o)) / d;
                return (t > 0.).then_some(a * (t * c - a.dot(o)));
            }
            Handle::Plane { u, v } => Vec3::from(u).cross(v.into()),
            Handle::Uniform => return Some(Vec3::new(p.x - p.y, 0., 0.)),
            Handle::Ring(n) => Vec3::from(n),
            Handle::Center => self.cam.rotation() * Vec3::Z,
        };
        let den = n.dot(r);
        if den.abs() < 0.03 {
            return None;
        }
        let t = n.dot(o) / den;
        (t > 0.).then_some(t * r - o)
    }
    // 同一套投影顶点用于绘制和拾取；近乎侧视的控制面省略。
    /// 从按下点重新求总量。杆缩放按屏幕距离指数映射，穿过中心仍为正。
    fn sample(self, spec: &HandleSpec, start: Vec3, p: Pos2) -> Option<Vec3> {
        let q = self.point(spec.shape, p)?;
        let delta = match spec.shape {
            Handle::Ring(axis) => {
                let n = Vec3::from(axis);
                let (a, b) = (start.try_normalize()?, q.try_normalize()?);
                n * n.dot(a.cross(b)).atan2(a.dot(b)).to_degrees()
            }
            Handle::Scale(axis) => {
                let n = Vec3::from(axis);
                let depth = (self.origin - self.cam.eye()).dot(self.cam.rotation() * Vec3::NEG_Z);
                let amount = (q - start).dot(n) * self.f / (depth * spec.size);
                Vec3::ONE + n.abs() * (amount.clamp(-12., 12.).exp2() - 1.)
            }
            Handle::Uniform => Vec3::splat(((q.x - start.x) / 100.).clamp(-12., 12.).exp2()),
            _ => q - start,
        };
        delta.is_finite().then_some(delta)
    }
    fn layout(
        self,
        specs: &[HandleSpec],
        painter: Option<&egui::Painter>,
        pointer: Option<Pos2>,
        hot: Option<usize>,
    ) -> Option<usize> {
        let c = self.project(self.origin)?;
        let depth = (self.origin - self.cam.eye()).dot(self.cam.rotation() * Vec3::NEG_Z);
        let scale = depth / self.f;
        let mut best = 7.;
        let mut hit = None;
        let color = |h, base| if hot == Some(h) { C::WHITE } else { base };
        for (h, spec) in specs.iter().enumerate() {
            let Handle::Plane { u, v } = spec.shape else {
                continue;
            };
            let a = Vec3::from(u);
            let tangent_v = Vec3::from(v);
            let unit = scale * spec.size;
            let [r, g, b] = spec.rgb;
            let tint = C::from_rgb(r, g, b);
            let [Some(u), Some(v), Some(w), Some(z)] =
                [(0.22, 0.22), (0.49, 0.22), (0.49, 0.49), (0.22, 0.49)]
                    .map(|(x, y)| self.project(self.origin + (x * a + y * tangent_v) * unit))
            else {
                continue;
            };
            let pts = [u, v, w, z];
            let cross = |a: Vec2, b: Vec2| a.x * b.y - a.y * b.x;
            let area = cross(v - u, z - u);
            if area.abs() < 95. {
                continue;
            }
            if let Some(p) = pointer
                && (0..4).all(|j| cross(pts[(j + 1) % 4] - pts[j], p - pts[j]) * area >= 0.)
            {
                hit = Some(h);
            }
            if let Some(g) = painter {
                g.add(Shape::convex_polygon(
                    pts.to_vec(),
                    color(h, tint).gamma_multiply(0.88),
                    Stroke::new(1., color(h, tint)),
                ));
            }
        }
        // 同一圈透视投影线段负责拾取与绘制，掠射视角隐藏退化的圆。
        for (h, spec) in specs.iter().enumerate() {
            let Handle::Ring(axis) = spec.shape else {
                continue;
            };
            let n = Vec3::from(axis);
            if n.dot(self.ray(c)).abs() < 0.06 {
                continue;
            }
            let u = n.any_orthonormal_vector();
            let v = n.cross(u);
            let col = color(h, C::from_rgb(spec.rgb[0], spec.rgb[1], spec.rgb[2]));
            let vertex = |i: usize| {
                let (s, t) = (std::f32::consts::TAU * (i as f32 / 80.)).sin_cos();
                self.project(self.origin + (u * t + v * s) * scale * spec.size)
            };
            let mut last = vertex(0);
            for i in 1..=80 {
                let next = vertex(i);
                if let (Some(a), Some(b)) = (last, next) {
                    if let Some(p) = pointer {
                        let ab = b - a;
                        let t = ((p - a).dot(ab) / ab.length_sq().max(1e-7)).clamp(0., 1.);
                        let dist = p.distance(a + t * ab);
                        if dist < best {
                            best = dist;
                            hit = Some(h);
                        }
                    }
                    if let Some(g) = painter {
                        g.line_segment(
                            [a, b],
                            Stroke::new(if hot == Some(h) { 5. } else { 3. }, col),
                        );
                    }
                }
                last = next;
            }
        }
        for (h, spec) in specs.iter().enumerate() {
            let (Handle::Arrow(a) | Handle::Scale(a)) = spec.shape else {
                continue;
            };
            let [r, g, b] = spec.rgb;
            let tint = C::from_rgb(r, g, b);
            let Some(tip) = self.project(self.origin + Vec3::from(a) * scale * spec.size) else {
                continue;
            };
            let l = tip.distance(c);
            if l < 24. {
                continue;
            }
            let d = (tip - c) / l;
            if let Some(p) = pointer {
                let q = c + d * (p - c).dot(d).clamp(0., l);
                let dist = p.distance(q);
                if dist < best {
                    hit = Some(h);
                    best = dist;
                }
            }
            if let Some(g) = painter {
                let base = tip - d * 14.;
                let side = Vec2::new(-d.y, d.x) * 6.;
                let col = color(h, tint);
                if matches!(spec.shape, Handle::Scale(_)) {
                    g.line_segment([c, tip], Stroke::new(4., col));
                    g.rect_filled(egui::Rect::from_center_size(tip, Vec2::splat(13.)), 1., col);
                    continue;
                }
                g.line_segment([c, base], Stroke::new(6., C::BLACK.gamma_multiply(0.45)));
                g.line_segment([c, base], Stroke::new(4., col));
                g.add(Shape::convex_polygon(
                    vec![tip, base + side, base - side],
                    col,
                    Stroke::NONE,
                ));
            }
        }
        for (h, spec) in specs.iter().enumerate() {
            if !matches!(spec.shape, Handle::Center | Handle::Uniform) {
                continue;
            }
            let [r, g, b] = spec.rgb;
            let tint = C::from_rgb(r, g, b);
            if let Some(g) = painter {
                if spec.shape == Handle::Uniform {
                    g.rect_filled(
                        egui::Rect::from_center_size(c, Vec2::splat(spec.size * 2.)),
                        1.,
                        color(h, tint),
                    );
                } else {
                    g.circle(c, spec.size, color(h, tint), Stroke::new(1.5, C::BLACK));
                }
            }
            if pointer.is_some_and(|p| p.distance(c) <= spec.size + 2.) {
                hit = Some(h);
            }
        }
        hit
    }
}
struct Grab {
    frame: Frame,
    h: usize,
    specs: Arc<[HandleSpec]>,
    start: Vec3,
    offset: Vec3,
    released: bool,
}
#[derive(Default)]
pub(super) struct Gizmo {
    all: Arc<[HandleSpec]>,
    mode: Mode,
    specs: Arc<[HandleSpec]>,
    cursor: Option<Pos2>,
    frame: Option<Frame>,
    grab: Option<Grab>,
}
impl Gizmo {
    fn filter(&mut self) {
        self.specs = self
            .all
            .iter()
            .filter(|s| s.shape.mode() == self.mode)
            .cloned()
            .collect();
        self.frame = None;
    }
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
        let old = self.mode;
        ui.add_enabled_ui(self.grab.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (mode, label) in [
                    (Mode::Move, "移动"),
                    (Mode::Rotate, "旋转"),
                    (Mode::Scale, "缩放"),
                ] {
                    if self.all.iter().any(|s| s.shape.mode() == mode) {
                        ui.selectable_value(&mut self.mode, mode, label);
                    }
                }
            });
        });
        if self.mode != old {
            self.filter();
        }
        ui.small(match self.mode {
            Mode::Move => "沿箭头或色块拖动，白心自由移动",
            Mode::Rotate => "沿彩环绕世界轴旋转",
            Mode::Scale => "方头沿轴缩放，白心向右上拖动等比放大",
        });
    }
    pub(super) fn stop(&mut self) -> bool {
        self.grab.take().is_some()
    }
}
impl Editor {
    pub fn set_handles(&mut self, specs: Arc<[HandleSpec]>) {
        if !Arc::ptr_eq(&specs, &self.gizmo.all) {
            self.gizmo.all = specs;
            if !self
                .gizmo
                .all
                .iter()
                .any(|s| s.shape.mode() == self.gizmo.mode)
            {
                self.gizmo.mode = Mode::Move;
            }
            self.gizmo.filter();
        }
    }
    fn begin_handle(&mut self, p: Pos2) -> bool {
        let Some(frame) = self.gizmo.frame else {
            return false;
        };
        let Some(h) = frame.layout(&self.gizmo.specs, None, Some(p), None) else {
            return false;
        };
        let Some(start) = frame.point(self.gizmo.specs[h].shape, p) else {
            return false;
        };
        let Some(row) = &self.row else {
            return false;
        };
        let ids = if self.marked.is_empty() {
            vec![row.entity.clone()]
        } else {
            self.marked.iter().cloned().collect()
        };
        self.pending = Some(Action::StartDrag(
            ids,
            self.gizmo.specs[h].name.clone(),
            Some(frame.origin.to_array()),
        ));
        self.gizmo.grab = Some(Grab {
            specs: self.gizmo.specs.clone(),
            frame,
            h,
            start,
            offset: self.gizmo.mode.identity().into(),
            released: false,
        });
        true
    }
    pub fn grabbing(&self) -> bool {
        self.gizmo.grab.is_some()
    }
    pub fn handle_event(
        &mut self,
        ctx: &egui::Context,
        e: &E,
        enabled: bool,
        gesture: Gesture,
    ) -> bool {
        if let E::CursorMoved { position, .. } = e {
            let s = ctx.pixels_per_point();
            self.gizmo.cursor = Some(egui::pos2(position.x as f32 / s, position.y as f32 / s));
        }
        if matches!(e, E::CursorLeft { .. }) {
            self.gizmo.cursor = None;
        }
        if self.gizmo.grab.is_some() {
            if matches!(
                e,
                E::Focused(false)
                    | E::CursorLeft { .. }
                    | E::Resized(_)
                    | E::ScaleFactorChanged { .. }
            ) || gesture == Gesture::Cancel
            {
                self.cancel_drag();
                return true;
            }
            if gesture == Gesture::Release {
                self.gizmo.grab.as_mut().unwrap().released = true;
            }
            return matches!(
                e,
                E::CursorMoved { .. }
                    | E::MouseInput { .. }
                    | E::MouseWheel { .. }
                    | E::KeyboardInput { .. }
            );
        }
        if enabled
            && self.open
            && self.pending.is_none()
            && self.drag.is_none()
            && gesture == Gesture::Start
            && let Some(p) = self.gizmo.cursor
            && ctx
                .layer_id_at(p)
                .is_none_or(|l| l.order == egui::Order::Background)
        {
            return self.begin_handle(p);
        }
        false
    }
    pub fn overlay(&mut self, ctx: &egui::Context, view: Option<(Orbit, [u32; 2])>) {
        self.gizmo.frame = None;
        let Some((cam, [w, h])) = view.filter(|_| self.open) else {
            if self.gizmo.grab.is_some() {
                self.cancel_drag();
            }
            return;
        };
        let pointer = self.gizmo.cursor;
        let g = ctx.layer_painter(egui::LayerId::background());
        if let Some(a) = &mut self.gizmo.grab {
            if let Some(p) = pointer
                && let Some(value) = a.frame.sample(&a.specs[a.h], a.start, p)
            {
                a.offset = value;
            }
            let mut draw = a.frame;
            if a.specs[a.h].shape.mode() == Mode::Move {
                draw.origin += a.offset;
            } else if let Some(p) = pointer {
                let label = match a.specs[a.h].shape {
                    Handle::Ring(n) => format!("{:.1}°", a.offset.dot(n.into())),
                    Handle::Scale(n) => format!("× {:.3}", a.offset.dot(n.into())),
                    _ => format!("× {:.3}", a.offset.x),
                };
                g.text(
                    p + Vec2::new(12., -12.),
                    egui::Align2::LEFT_BOTTOM,
                    label,
                    egui::FontId::monospace(15.),
                    C::WHITE,
                );
            }
            draw.layout(&a.specs, Some(&g), None, Some(a.h));
            if let Some(lamp) = &self.lamp {
                draw.light(&g, lamp);
            }
            if !matches!(self.pending, Some(Action::StartDrag(..))) {
                let delta = a.offset.to_array();
                if a.released {
                    self.pending = Some(Action::Drag(delta, Some(true)));
                    self.gizmo.grab = None;
                    self.last_offset = None;
                } else if self.last_offset != Some(delta) {
                    self.last_offset = Some(delta);
                    self.pending = Some(Action::Drag(delta, None));
                }
            }
            if self.pending.is_some() {
                ctx.request_repaint();
            }
            return;
        }
        let Some(row) = &self.row else {
            return;
        };
        if row.kind == "camera" || self.drag.is_some() || self.refresh || h == 0 {
            return;
        }
        let scale = ctx.pixels_per_point();
        let center = egui::pos2(w as f32 / (2. * scale), h as f32 / (2. * scale));
        let f = center.y / (cam.vertical_fov().to_radians() * 0.5).tan();
        let frame = Frame {
            cam,
            center,
            f,
            origin: if self.marked.is_empty() {
                row.world_position.into()
            } else {
                self.pivot.into()
            },
        };
        if row.kind == "light"
            && let Some(lamp) = &self.lamp
        {
            frame.light(&g, lamp);
        }
        let hot = frame.layout(&self.gizmo.specs, None, pointer, None);
        frame.layout(&self.gizmo.specs, Some(&g), None, hot);
        self.gizmo.frame = Some(frame);
    }
}

#[cfg(test)]
#[path = "../../tests/unit/transform_panel/gizmo.rs"]
mod tests;
