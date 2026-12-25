//! 三维世界轴和双轴平面。按下后固定投影与约束，鼠标采样始终相对按下点。
mod boxes;
mod corners;
pub(crate) use corners::CornerStart;
mod markers;
use super::{Action, Editor};
use crate::input::Gesture;
use egui::{Color32 as C, Pos2, Shape, Stroke, Vec2};
use glam::Vec3;
use rayweft_view::camera::Orbit;
use rayweft_view::gizmos::{HandleSpec, Mode, Shape3 as Handle};
use std::sync::Arc;
use winit::event::WindowEvent as E;

/// 数值条和视口使用相同的对数倍率；非活动分量保持 1，反向拖动始终为正。
pub(super) fn stretch(axis: Vec3, octaves: f32) -> Vec3 {
    Vec3::ONE + axis.abs() * (octaves.clamp(-12., 12.).exp2() - 1.)
}

#[derive(Clone, Copy)]
struct Frame {
    cam: Orbit,
    center: Pos2,
    f: f32,
    origin: Vec3,
}
impl Frame {
    fn new(cam: Orbit, [w, h]: [u32; 2], scale: f32, origin: Vec3) -> Self {
        let center = egui::pos2(w as f32 / (2. * scale), h as f32 / (2. * scale));
        let f = center.y / (cam.vertical_fov().to_radians() * 0.5).tan();
        Self {
            cam,
            center,
            f,
            origin,
        }
    }
    fn to_eye(self, p: Vec3) -> Vec3 {
        self.cam.rotation().conjugate() * (p - self.cam.eye())
    }
    fn project(self, p: Vec3) -> Option<Pos2> {
        self.screen(self.to_eye(p))
    }
    fn screen(self, v: Vec3) -> Option<Pos2> {
        if !self.cam.clip().contains(v) {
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
                return (t >= self.cam.ray_min(r)?).then_some(a * (t * c - a.dot(o)));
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
        (t >= self.cam.ray_min(r)?).then_some(t * r - o)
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
                stretch(n, amount)
            }
            Handle::Uniform => stretch(Vec3::ONE, (q.x - start.x) / 100.),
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
    markers: markers::Layer,
    all: Arc<[HandleSpec]>,
    mode: Mode,
    specs: Arc<[HandleSpec]>,
    pub(super) scrubs: Vec<super::scrub::ScrubButton>,
    cursor: Option<Pos2>,
    frame: Option<Frame>,
    grab: Option<Grab>,
    resize: Option<boxes::Resize>,
}
impl Gizmo {
    fn filter(&mut self) {
        self.specs = self
            .all
            .iter()
            .filter(|s| s.shape.mode() == self.mode)
            .cloned()
            .collect();
        self.scrubs = super::scrub::ScrubButton::for_handles(&self.specs);
        self.invalidate_frame();
    }
    // 窗口各自重绘，主窗画出新手柄前不能用旧投影发起拖动。
    pub(super) fn invalidate_frame(&mut self) {
        self.frame = None;
        self.markers.boxes.invalidate();
        self.markers.selection = None;
    }
    pub(super) fn box_pivot(&self) -> Option<[f32; 3]> {
        self.markers.boxes.frame().map(|frame| frame.origin.into())
    }
    pub(super) fn controls(&mut self, ui: &mut egui::Ui, scrubbing: bool) -> bool {
        let old = self.mode;
        ui.add_enabled_ui(
            self.grab.is_none() && self.resize.is_none() && !scrubbing,
            |ui| {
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
            },
        );
        if self.mode != old {
            self.filter();
        }
        ui.small(match self.mode {
            Mode::Move => "沿箭头或色块拖动，白心自由移动",
            Mode::Rotate => "沿彩环绕世界轴旋转",
            Mode::Scale => "拖菱形角固定对角等比缩放，方头沿轴，白心绕枢轴",
        });
        self.mode != old
    }
    pub(super) fn stop(&mut self) -> bool {
        self.grab.take().is_some() || self.resize.take().is_some()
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
                self.gizmo.mode = self
                    .gizmo
                    .all
                    .first()
                    .map_or(Mode::Move, |spec| spec.shape.mode());
            }
            self.gizmo.filter();
        }
    }
    fn begin_handle(&mut self, p: Pos2) -> bool {
        let Some(frame) = self.gizmo.frame else {
            return false;
        };
        if let Some(world) = self.gizmo.markers.world
            && let Some(resize) = self.gizmo.markers.boxes.start(p, world)
        {
            self.pending = Some(match resize.motion {
                boxes::Motion::Boundary { initial, .. } => Action::StartBoundary(initial),
                boxes::Motion::Scale { sides, .. } => {
                    let Some(start) = self.corner_start(sides) else {
                        return false;
                    };
                    Action::StartCorner(start)
                }
            });
            self.last_offset = Some(resize.delta);
            self.gizmo.resize = Some(resize);
            return true;
        }
        let Some(h) = frame.layout(&self.gizmo.specs, None, Some(p), None) else {
            return false;
        };
        let Some(start) = frame.point(self.gizmo.specs[h].shape, p) else {
            return false;
        };
        if !self.begin_drag(self.gizmo.specs[h].name.clone(), frame.origin.to_array()) {
            return false;
        }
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
        self.gizmo.grab.is_some() || self.gizmo.resize.is_some()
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
        if self.grabbing() {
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
                if let Some(resize) = &mut self.gizmo.resize {
                    resize.released = true;
                }
                if let Some(grab) = &mut self.gizmo.grab {
                    grab.released = true;
                }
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
            && self.viewport_editing()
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
        let view = view.filter(|(_, [w, h])| *w > 0 && *h > 0);
        let g = ctx.layer_painter(egui::LayerId::background());
        let box_edit = self.current_clip() && !self.targets_group();
        let held = self
            .gizmo
            .resize
            .as_ref()
            .map(|a| a.frame)
            .or_else(|| self.gizmo.grab.as_ref().map(|a| a.frame));
        self.gizmo
            .markers
            .paint(&g, view, box_edit && !self.refresh, &self.gizmo.specs, held);
        let Some((cam, size)) = view.filter(|_| self.viewport_editing()) else {
            if self.grabbing() {
                self.cancel_drag();
            }
            return;
        };
        let pointer = self.gizmo.cursor;
        if let Some(a) = &mut self.gizmo.resize {
            if let Some(p) = pointer {
                a.sample(p);
                let [x, y, z] = a.delta;
                g.text(
                    p + Vec2::new(12., -15.),
                    egui::Align2::LEFT_BOTTOM,
                    match a.motion {
                        boxes::Motion::Boundary { .. } => format!("Δ {x:.3}  {y:.3}  {z:.3} m"),
                        boxes::Motion::Scale { .. } => format!("× {x:.4} · 固定对角"),
                    },
                    egui::FontId::monospace(14.),
                    C::WHITE,
                );
            }
            self.gizmo.markers.boxes.knobs(&g, pointer);
            if !matches!(
                self.pending,
                Some(Action::StartBoundary(_) | Action::StartCorner(_))
            ) {
                let (delta, released) = (a.delta, a.released);
                if released {
                    self.gizmo.resize = None;
                }
                self.sample_drag(delta, released);
            }
            if self.pending.is_some() {
                ctx.request_repaint();
            }
            return;
        }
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
            if !matches!(self.pending, Some(Action::StartDrag(..))) {
                let released = a.released;
                let delta = a.offset.to_array();
                if released {
                    self.gizmo.grab = None;
                }
                self.sample_drag(delta, released);
            }
            if self.pending.is_some() {
                ctx.request_repaint();
            }
            return;
        }
        let Some(row) = &self.row else {
            return;
        };
        if row.kind == "camera" || self.drag.is_some() || self.refresh {
            return;
        }
        let frame = if box_edit {
            let Some(frame) = self.gizmo.markers.boxes.frame() else {
                return;
            };
            frame
        } else {
            Frame::new(
                cam,
                size,
                ctx.pixels_per_point(),
                self.world_pivot(row).into(),
            )
        };
        let hot = frame.layout(&self.gizmo.specs, None, pointer, None);
        frame.layout(&self.gizmo.specs, Some(&g), None, hot);
        self.gizmo.markers.boxes.knobs(&g, pointer);
        self.gizmo.frame = Some(frame);
    }
}

#[cfg(test)]
#[path = "../../tests/unit/transform_panel/gizmo.rs"]
mod tests;
