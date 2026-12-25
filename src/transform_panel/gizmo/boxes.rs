//! 三维框在编辑层投影。命中只认最后画出的像素，打开的边界没有虚构的抓手。
use super::{C, Editor, Frame, Handle, Mode, Pos2, Shape, Stroke, Vec2, Vec3};
use bevy_ecs::{entity::Entity, world::WorldId};
use egui::{Painter, Rect};
use glam::Mat3;
use rayweft_view::{
    camera::Orbit,
    clipping::ClipVolume,
    gizmos::{
        BoundaryStart,
        markers::{BoxMarker, ModelBox},
    },
    transforms::clips::Grip,
};

/// 无限轴以局部示意窗表示。上下限都存在时绝不改变尺寸；虚边没有交点身份。
#[derive(Clone, Copy)]
struct Bounds {
    lo: Vec3,
    hi: Vec3,
    center: Vec3,
    shape: ClipVolume,
}

impl Bounds {
    fn new(shape: ClipVolume) -> Self {
        let (lo, hi) = shape.bounds();
        let span = (0..3)
            .filter_map(|i| Some(hi[i]? - lo[i]?))
            .reduce(f32::max)
            .unwrap_or(2.);
        let center = Vec3::from_array(std::array::from_fn(|i| match (lo[i], hi[i]) {
            (Some(l), Some(h)) => l * 0.5 + h * 0.5,
            (Some(l), None) => l + span * 0.5,
            (None, Some(h)) => h - span * 0.5,
            _ => 0.,
        }));
        let lo = Vec3::from_array(std::array::from_fn(|i| {
            lo[i].unwrap_or(center[i] - span * 0.5)
        }));
        let hi = Vec3::from_array(std::array::from_fn(|i| {
            hi[i].unwrap_or(center[i] + span * 0.5)
        }));
        Self {
            lo,
            hi,
            center,
            shape,
        }
    }

    fn point(self, sides: [i8; 3]) -> Vec3 {
        Vec3::from_array(std::array::from_fn(|i| match sides[i] {
            -1 => self.lo[i],
            1 => self.hi[i],
            _ => self.center[i],
        }))
    }

    fn grips(self) -> impl Iterator<Item = Grip> {
        (0..27).filter_map(move |v| Grip::new(self.shape, [v % 3 - 1, v / 3 % 3 - 1, v / 9 - 1]))
    }

    /// 沿每轴只生成四条候选线。两侧面都存在才是真棱；只有一面时画有限示意虚线。
    fn edges(self, mut emit: impl FnMut(Vec3, Vec3, bool)) {
        let (lo, hi) = self.shape.bounds();
        for i in 0..3 {
            let j = (i + 1) % 3;
            let k = (i + 2) % 3;
            for (a, u) in [(self.lo[j], lo[j]), (self.hi[j], hi[j])] {
                for (b, v) in [(self.lo[k], lo[k]), (self.hi[k], hi[k])] {
                    if u.is_none() && v.is_none() {
                        continue;
                    }
                    let mut start = self.lo;
                    start[j] = a;
                    start[k] = b;
                    let mut end = start;
                    end[i] = self.hi[i];
                    emit(start, end, u.is_none() || v.is_none());
                }
            }
        }
    }
}

/// 在透视除法前裁到近面和视口四边，端点在镜头后也保留穿过视口的那部分。
fn segment(frame: Frame, area: Rect, a: Vec3, b: Vec3) -> Option<[Pos2; 2]> {
    let [a, b] = [a, b].map(|p| frame.to_eye(p).as_dvec3());
    let planes = |v: glam::DVec3| {
        let z = -v.z;
        let x = v.x * frame.f as f64;
        let y = -v.y * frame.f as f64;
        [
            z - frame.cam.near_clip() as f64,
            x + (frame.center.x - area.left()) as f64 * z,
            (area.right() - frame.center.x) as f64 * z - x,
            y + (frame.center.y - area.top()) as f64 * z,
            (area.bottom() - frame.center.y) as f64 * z - y,
        ]
    };
    let (mut lo, mut hi) = (0f64, 1f64);
    for (p, q) in planes(a).into_iter().zip(planes(b)) {
        if p < 0. && q < 0. {
            return None;
        }
        if p < 0. {
            lo = lo.max(p / (p - q));
        }
        if q < 0. {
            hi = hi.min(p / (p - q));
        }
    }
    if lo > hi {
        return None;
    }
    let line = [lo, hi].map(|t| {
        let v = a.lerp(b, t);
        frame.center + Vec2::new((v.x / -v.z) as f32, (v.y / v.z) as f32) * frame.f
    });
    line.iter().all(|p| p.is_finite()).then_some(line)
}

struct Line {
    entity: Entity,
    pixels: [Pos2; 2],
}

const MODEL_RGB: [u8; 3] = [255, 172, 64];

#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Boundary(Grip),
    Corner([i8; 3]),
}

impl Spot {
    fn sides(self) -> [i8; 3] {
        match self {
            Self::Boundary(grip) => grip.sides(),
            Self::Corner(sides) => sides,
        }
    }
}

#[derive(Clone, Copy)]
struct Knob {
    grip: Spot,
    center: Pos2,
    anchor: Vec3,
    depth: f32,
}

#[derive(Default)]
pub(super) struct Boxes {
    pub(super) hidden: bool,
    overview: bool,
    lines: Vec<Line>,
    grips: Vec<Knob>,
    active: Option<(BoxMarker, Frame)>,
    model: Option<(ModelBox, Frame)>,
    inset: Option<Rect>,
}

impl Boxes {
    pub(super) fn invalidate(&mut self) {
        self.active = None;
        self.model = None;
        self.inset = None;
        self.grips.clear();
        self.lines.clear();
    }

    pub(super) fn over_inset(&self, p: Pos2) -> bool {
        self.inset.is_some_and(|rect| rect.contains(p))
    }

    pub(super) fn at(&self, p: Pos2) -> Option<Entity> {
        if self.over_inset(p) {
            return self.active.map(|(m, _)| m.entity);
        }
        self.lines.iter().rev().find_map(|line| {
            let [a, b] = line.pixels;
            let v = b - a;
            let closest = a + v * ((p - a).dot(v) / v.length_sq().max(1e-6)).clamp(0., 1.);
            (p.distance_sq(closest) <= 20.).then_some(line.entity)
        })
    }

    pub(super) fn hits_grip(&self, p: Pos2) -> bool {
        self.hit(p).is_some()
    }

    fn hit(&self, p: Pos2) -> Option<&Knob> {
        self.grips
            .iter()
            .rev()
            .filter(|k| k.center.distance_sq(p) <= 81.)
            .min_by(|a, b| a.center.distance_sq(p).total_cmp(&b.center.distance_sq(p)))
    }

    fn wire(&mut self, g: &Painter, frame: Frame, area: Rect, marker: BoxMarker) {
        let [r, green, b] = marker.rgb;
        let color = C::from_rgb(r, green, b);
        let width = if marker.selected { 2.25 } else { 1.4 };
        let transform = marker.transform;
        Bounds::new(marker.shape).edges(|a, b, dashed| {
            let [a, b] = [a, b].map(|p| transform.transform_point3(p));
            let Some(pixels) = segment(frame, area, a, b) else {
                return;
            };
            for stroke in [
                Stroke::new(width + 2., C::from_black_alpha(180)),
                Stroke::new(width, color),
            ] {
                if dashed {
                    g.extend(Shape::dashed_line(&pixels, stroke, 7., 5.));
                } else {
                    g.line_segment(pixels, stroke);
                }
            }
            self.lines.push(Line {
                entity: marker.entity,
                pixels,
            });
        });
    }

    pub(super) fn paint(
        &mut self,
        g: &Painter,
        frame: Frame,
        markers: &[BoxMarker],
        edit: bool,
        held: Option<Frame>,
    ) {
        self.invalidate();
        if self.hidden {
            return;
        }
        let area = Rect::from_min_max(Pos2::ZERO, frame.center + frame.center.to_vec2());
        for &marker in markers.iter().filter(|m| !m.selected) {
            self.wire(g, frame, area, marker);
        }
        let Some(&marker) = markers.iter().find(|m| m.selected) else {
            return;
        };
        self.wire(g, frame, area, marker);
        if !edit {
            return;
        }
        let bounds = Bounds::new(marker.shape);
        let pivot = marker.transform.transform_point3(bounds.center);
        // 从按下到松开，取景和约束使用同一投影；不能边拖边重新包围模型，
        // 否则对面即使在世界里未动，屏幕上也会跟着手柄跑。
        let mut local = Frame {
            origin: pivot,
            ..held.unwrap_or(frame)
        };
        let mut clip = area;
        let overview = held.map_or_else(
            || {
                let (lo, hi) = marker.shape.bounds();
                let inside = lo.iter().chain(&hi).all(Option::is_some)
                    && marker
                        .shape
                        .contains(marker.transform.inverse().transform_point3(frame.cam.eye()));
                self.overview
                    || inside
                    || !local
                        .project(pivot)
                        .is_some_and(|p| area.shrink(40.).contains(p))
                    || !bounds.grips().any(|grip| {
                        frame
                            .project(
                                marker
                                    .transform
                                    .transform_point3(bounds.point(grip.sides())),
                            )
                            .is_some_and(|p| area.shrink(8.).contains(p))
                    })
            },
            |original| original.center != frame.center,
        );
        if overview {
            let edge = 324f32.min(area.width() - 24.).min(area.height() - 64.);
            if edge >= 120. {
                clip = Rect::from_min_size(
                    area.right_bottom() - Vec2::splat(edge + 12.),
                    Vec2::splat(edge),
                );
                if held.is_none() {
                    let half =
                        Mat3::from_mat4(marker.transform).abs() * ((bounds.hi - bounds.lo) * 0.5);
                    let cam = Orbit::fit(pivot - half, pivot + half, 1.);
                    local = Frame {
                        cam,
                        center: clip.center(),
                        f: edge * 0.44 / (cam.vertical_fov().to_radians() * 0.5).tan(),
                        origin: pivot,
                    };
                }
                self.inset = Some(clip);
                g.rect_filled(clip, 7., C::from_rgba_unmultiplied(21, 25, 34, 232));
                g.text(
                    clip.left_top() + Vec2::splat(8.),
                    egui::Align2::LEFT_TOP,
                    "框总览 · 独立取景",
                    egui::FontId::proportional(13.),
                    C::WHITE,
                );
                self.wire(g, local, clip, marker);
            }
        }
        self.active = Some((marker, local));
        for grip in bounds.grips() {
            let anchor = marker
                .transform
                .transform_point3(bounds.point(grip.sides()));
            self.project_knob(local, clip, Spot::Boundary(grip), anchor);
        }
        self.separate(g, clip, local.project(pivot), |_| true);
    }

    /// 模型只画真实的角和相邻棱，不创建可拾取的裁剪线或虚构的厚度。
    pub(super) fn model(
        &mut self,
        g: &Painter,
        frame: Frame,
        bounds: ModelBox,
        specs: &[super::HandleSpec],
    ) {
        let area = Rect::from_min_max(Pos2::ZERO, frame.center + frame.center.to_vec2());
        self.model = Some((bounds, frame));
        let flat = bounds.min.cmpeq(bounds.max);
        for bits in 0..8 {
            let sides = std::array::from_fn(|i| if bits & (1 << i) == 0 { -1 } else { 1 });
            if (0..3).any(|i| flat.test(i) && sides[i] > 0) {
                continue;
            }
            let anchor = bounds.point(sides);
            self.project_knob(frame, area, Spot::Corner(sides), anchor);
            for i in 0..3 {
                if flat.test(i) || sides[i] > 0 {
                    continue;
                }
                let mut next = sides;
                next[i] = 1;
                if let Some(line) = segment(frame, area, anchor, bounds.point(next)) {
                    g.line_segment(
                        line,
                        Stroke::new(1.2, C::from_rgba_unmultiplied(255, 172, 64, 186)),
                    );
                }
            }
        }
        self.separate(g, area, frame.project(frame.origin), |p| {
            frame.layout(specs, None, Some(p), None).is_none()
        });
    }

    fn project_knob(&mut self, frame: Frame, area: Rect, grip: Spot, anchor: Vec3) {
        let eye = frame.to_eye(anchor);
        if let Some(center) = frame.screen(eye).filter(|&p| area.shrink(5.).contains(p)) {
            self.grips.push(Knob {
                grip,
                anchor,
                center,
                depth: -eye.z,
            });
        }
    }

    fn separate(
        &mut self,
        g: &Painter,
        clip: Rect,
        center: Option<Pos2>,
        available: impl Fn(Pos2) -> bool,
    ) {
        self.grips.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        // 正视、薄片或微小框会让多个抓手重合。用引线分开，拖动仍从真实三维点计算。
        for i in 0..self.grips.len() {
            let p = self.grips[i].center;
            let free = |q: Pos2| {
                clip.shrink(7.).contains(q)
                    && available(q)
                    && center.is_none_or(|c| c.distance_sq(q) > 19. * 19.)
                    && self.grips[..i]
                        .iter()
                        .all(|other| other.center.distance_sq(q) >= 16. * 16.)
            };
            if !free(p) {
                let alt = (1..=6)
                    .flat_map(|ring| {
                        (0..8 * ring).map(move |j| {
                            let angle = std::f32::consts::TAU * j as f32 / (8 * ring) as f32;
                            p - Vec2::angled(angle) * (ring as f32 * 19.)
                        })
                    })
                    .find(|&q| free(q));
                if let Some(q) = alt {
                    g.line_segment([p, q], Stroke::new(1.3, C::WHITE));
                    self.grips[i].center = q;
                }
            }
        }
    }

    pub(super) fn knobs(&self, g: &Painter, p: Option<Pos2>) {
        let hot = p.and_then(|p| self.hit(p)).map(|k| k.grip);
        let [r, green, b] = self.active.map_or(MODEL_RGB, |(marker, _)| marker.rgb);
        for k in &self.grips {
            let p = k.center;
            let count = k.grip.sides().iter().filter(|&&s| s != 0).count();
            let highlight = Some(k.grip) == hot;
            let radius = if highlight {
                7.
            } else if count == 1 {
                6.
            } else {
                5.
            };
            let fill = if highlight {
                C::WHITE
            } else {
                C::from_rgb(r, green, b)
            };
            let stroke = Stroke::new(1.7, C::BLACK);
            match count {
                1 => {
                    g.circle(p, radius, fill, stroke);
                    g.circle_filled(p, 1.7, C::BLACK);
                }
                2 => {
                    g.rect(
                        Rect::from_center_size(p, Vec2::splat(radius * 2.)),
                        1.,
                        fill,
                        stroke,
                        egui::StrokeKind::Middle,
                    );
                }
                _ => {
                    let v = Vec2::X * (radius + 1.);
                    let h = Vec2::Y * (radius + 1.);
                    g.add(Shape::convex_polygon(
                        vec![p - v, p - h, p + v, p + h],
                        fill,
                        stroke,
                    ));
                }
            }
            if highlight {
                let text = match count {
                    1 => "拖面",
                    2 => "拖棱",
                    _ if self.model.is_some() => "等比缩放 · 固定对角",
                    _ => "拖角 · 等比",
                };
                g.text(
                    p + Vec2::new(11., -10.),
                    egui::Align2::LEFT_BOTTOM,
                    text,
                    egui::FontId::proportional(14.),
                    C::WHITE,
                );
            }
        }
    }

    pub(super) fn frame(&self) -> Option<Frame> {
        self.active.map(|(_, f)| f)
    }

    pub(super) fn start(&self, p: Pos2, world: WorldId) -> Option<Resize> {
        let &knob = self.hit(p)?;
        let (mut frame, handle, motion) = match knob.grip {
            Spot::Corner(sides) => {
                let (bounds, frame) = self.model?;
                let diagonal = knob.anchor - bounds.point(sides.map(|s| -s));
                let direction = diagonal.try_normalize()?;
                (
                    frame,
                    Handle::Arrow(direction.into()),
                    Motion::Scale { sides, diagonal },
                )
            }
            Spot::Boundary(grip) => {
                let (marker, frame) = self.active?;
                let sides = grip.sides();
                let basis = Mat3::from_mat4(marker.transform);
                let mut directions = Vec3::AXES
                    .into_iter()
                    .zip(sides)
                    .filter(|(_, side)| *side != 0)
                    .map(|(axis, side)| basis * axis * side as f32);
                let a = directions.next()?;
                let handle = match (directions.next(), directions.next()) {
                    (Some(_), Some(_)) => {
                        let bounds = Bounds::new(marker.shape);
                        let diagonal = basis * (bounds.point(sides) - bounds.center);
                        Handle::Arrow(diagonal.try_normalize()?.into())
                    }
                    (Some(b), None) => Handle::Plane {
                        u: a.normalize().into(),
                        v: b.normalize().into(),
                    },
                    _ => Handle::Arrow(a.normalize().into()),
                };
                let initial = BoundaryStart {
                    world,
                    marker,
                    grip,
                    anchor: knob.anchor.into(),
                };
                (
                    frame,
                    handle,
                    Motion::Boundary {
                        initial,
                        inverse: basis.inverse(),
                    },
                )
            }
        };
        frame.origin = knob.anchor;
        let projected = frame.project(knob.anchor)?;
        let start = frame.point(handle, projected);
        let delta = match motion {
            Motion::Boundary { .. } => [0.; 3],
            Motion::Scale { .. } => [1.; 3],
        };
        Some(Resize {
            motion,
            frame,
            handle,
            start,
            pointer: p,
            projected,
            delta,
            released: false,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum Motion {
    Boundary {
        initial: BoundaryStart,
        inverse: Mat3,
    },
    Scale {
        sides: [i8; 3],
        diagonal: Vec3,
    },
}

pub(super) struct Resize {
    pub(super) motion: Motion,
    pub(super) frame: Frame,
    handle: Handle,
    start: Option<Vec3>,
    pointer: Pos2,
    projected: Pos2,
    pub(super) delta: [f32; 3],
    pub(super) released: bool,
}

impl Resize {
    pub(super) fn sample(&mut self, pointer: Pos2) {
        let d = pointer - self.pointer;
        let world = if let Some(start) = self.start {
            let Some(end) = self.frame.point(self.handle, self.projected + d) else {
                return;
            };
            end - start
        } else {
            // 正对单面或沿棱平面看过去时射线约束降维。纵向拖动负责深度，
            // 棱还保留水平方向的第二自由度。映射比例在按下时冻结。
            let scale = -self.frame.to_eye(self.frame.origin).z / self.frame.f;
            match self.handle {
                Handle::Arrow(n) => Vec3::from(n) * (-d.y * scale),
                Handle::Plane { u, v } => (Vec3::from(u) * d.x - Vec3::from(v) * d.y) * scale,
                _ => unreachable!(),
            }
        };
        let value = match self.motion {
            Motion::Boundary { initial, inverse } => {
                let mut value = inverse * world;
                for (i, side) in initial.grip.sides().into_iter().enumerate() {
                    if side == 0 {
                        value[i] = 0.;
                    }
                }
                value
            }
            Motion::Scale { diagonal, .. } => {
                // 总位移投到按下时的世界对角线；与中心缩放相同的正倍率范围。
                let ratio = 1. + world.dot(diagonal) / diagonal.length_squared();
                Vec3::splat(ratio.clamp(1. / 4096., 4096.))
            }
        };
        if value.is_finite() {
            self.delta = value.to_array();
        }
    }
}

impl Editor {
    pub fn box_toolbar(&mut self, ui: &mut egui::Ui) {
        if self.gizmo.markers.batch.boxes.is_empty() {
            return;
        }
        let current = self.current_clip();
        let busy = self.grabbing() || self.drag.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            if ui
                .selectable_label(!self.gizmo.markers.boxes.hidden, "裁剪线框")
                .on_hover_text("仅控制编辑提示，不改变裁剪或成片")
                .clicked()
            {
                self.gizmo.markers.boxes.hidden ^= true;
                self.gizmo.invalidate_frame();
            }
            if !current || self.gizmo.markers.boxes.hidden {
                return;
            }
            ui.toggle_value(&mut self.gizmo.markers.boxes.overview, "框总览")
                .on_hover_text("在小视图里调整整个框，不移动相机。室内或枢轴离屏时自动显示");
            for (mode, label) in [
                (Mode::Move, "移动"),
                (Mode::Rotate, "旋转"),
                (Mode::Scale, "缩放"),
            ] {
                if self.gizmo.all.iter().any(|spec| spec.shape.mode() == mode)
                    && ui
                        .selectable_value(&mut self.gizmo.mode, mode, label)
                        .changed()
                {
                    self.gizmo.filter();
                }
            }
        });
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/transform_panel/boxes.rs"]
mod tests;
