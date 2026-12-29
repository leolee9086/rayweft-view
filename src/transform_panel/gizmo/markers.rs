//! 世界图形和屏幕标记共用手柄的镜头。先画说明线，再由远及近画图标，最后由上层画可拖动手柄。
use super::{Editor, Frame};
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};
use egui::{Color32, Painter, Pos2, Shape, Stroke, Vec2};
use glam::Vec3;
use rayweft_view::{
    camera::Orbit,
    gizmos::{
        Gizmos,
        markers::{Icon, MarkerView, Markers},
    },
};

#[derive(Default)]
pub(super) struct Layer {
    pub(super) batch: Markers,
    pub(super) selection: Option<super::corners::Selection>,
    pub(super) boxes: super::boxes::Boxes,
    pub(super) world: Option<WorldId>,
    painted: Option<(Orbit, [u32; 2], f32)>,
    visible: Vec<Projected>,
}

struct Projected {
    index: usize,
    center: Pos2,
    depth: f32,
}

impl Editor {
    pub fn sync_markers(&mut self, api: &Gizmos, w: &World, selected: Option<Entity>) {
        let idle = MarkerView::default();
        let view = if self.viewport_editing() && self.marker_view.editing == selected {
            &self.marker_view
        } else {
            &idle
        };
        let layer = &mut self.gizmo.markers;
        layer.painted = None;
        layer.world = Some(w.id());
        api.collect_markers(w, view, &mut layer.batch);
    }

    /// 只拾取本次文档最后实际画出的图标，按画笔顺序逆查。手柄和正在进行的操作优先。
    pub fn marker_at(
        &self,
        w: &World,
        cam: Orbit,
        size: [u32; 2],
        pixel: [f32; 2],
    ) -> Option<Entity> {
        let layer = &self.gizmo.markers;
        // 批次可能在上一次隐藏之前收集；命中前再按当前隐藏集核对。
        let hidden = w
            .get_resource::<rayweft_view::clipping::Visibility>()
            .map(|v| v.hidden_ids());
        let (camera, viewport, scale) = layer.painted?;
        if layer.world != Some(w.id())
            || camera != cam
            || viewport != size
            || !(0.0..size[0] as f32).contains(&pixel[0])
            || !(0.0..size[1] as f32).contains(&pixel[1])
            || self.grabbing()
            || self.drag.is_some()
        {
            return None;
        }
        let p = Pos2::from(pixel) / scale;
        if layer.boxes.hits_grip(p)
            || self.viewport_editing()
                && self
                    .gizmo
                    .frame
                    .is_some_and(|f| f.layout(&self.gizmo.specs, None, Some(p), None).is_some())
        {
            return None;
        }
        layer
            .visible
            .iter()
            .rev()
            .find_map(|point| {
                let icon = &layer.batch.icons[point.index];
                (icon.hit_radius > 0.
                    && point.center.distance_sq(p) <= icon.hit_radius.powi(2)
                    && w.get::<rayweft_view::scene::Node>(icon.entity).is_some()
                    && w.get::<bevy_ecs::entity_disabling::Disabled>(icon.entity)
                        .is_none()
                    && !hidden.is_some_and(|ids| ids.contains(&icon.entity)))
                .then_some(icon.entity)
            })
            .or_else(|| {
                layer.boxes.at(p).filter(|&id| {
                    w.get::<rayweft_view::scene::Node>(id).is_some()
                        && w.get::<bevy_ecs::entity_disabling::Disabled>(id).is_none()
                        && !hidden.is_some_and(|ids| ids.contains(&id))
                })
            })
    }
}

impl Layer {
    pub(super) fn paint(
        &mut self,
        g: &Painter,
        view: Option<(Orbit, [u32; 2])>,
        edit_boxes: bool,
        specs: &[super::HandleSpec],
        held: Option<Frame>,
    ) {
        self.painted = None;
        self.visible.clear();
        let Some((cam, size)) = view else {
            self.boxes.invalidate();
            return;
        };
        let scale = g.ctx().pixels_per_point();
        let frame = Frame::new(cam, size, scale, Vec3::ZERO);
        for wire in &self.batch.wires {
            let [r, g8, b, a] = wire.rgba;
            let stroke = Stroke::new(wire.width, Color32::from_rgba_unmultiplied(r, g8, b, a));
            for path in wire.paths.iter() {
                let points = path
                    .iter()
                    .map(|&v| frame.project(wire.transform.transform_point3(v)));
                visible_runs(points, |run| {
                    g.add(Shape::line(run, stroke));
                });
            }
        }
        self.boxes
            .paint(g, frame, &self.batch.boxes, edit_boxes, held);
        if let Some(model) = &self.selection {
            self.boxes.model(
                g,
                Frame {
                    origin: model.pivot,
                    ..frame
                },
                model.bounds,
                specs,
            );
        }
        for (index, icon) in self.batch.icons.iter().enumerate() {
            let eye = frame.to_eye(icon.anchor);
            if let Some(center) = frame.screen(eye)
                && g.clip_rect().contains(center)
                && !self.boxes.over_inset(center)
            {
                self.visible.push(Projected {
                    index,
                    center,
                    depth: -eye.z,
                });
            }
        }
        self.visible
            .sort_unstable_by(|a, b| b.depth.total_cmp(&a.depth).then(a.index.cmp(&b.index)));
        for point in &self.visible {
            paint_icon(g, point.center, &self.batch.icons[point.index]);
        }
        self.painted = Some((cam, size, scale));
    }
}

// 不用 filter_map：落到眼平面背后的顶点会把折线断开，不可跨缺口补一条穿屏线。
fn visible_runs(points: impl Iterator<Item = Option<Pos2>>, mut emit: impl FnMut(Vec<Pos2>)) {
    let mut run = Vec::new();
    for point in points.chain([None]) {
        if let Some(p) = point {
            run.push(p);
        } else if run.len() >= 2 {
            emit(std::mem::take(&mut run));
        } else {
            run.clear();
        }
    }
}

fn paint_icon(g: &Painter, center: Pos2, icon: &Icon) {
    let [r, green, b] = icon.rgb;
    // 先整体勾暗边，再画前景，明暗背景上都能看清交叉处。
    for stroke in [
        Stroke::new(3.8, Color32::BLACK),
        Stroke::new(1.7, Color32::from_rgb(r, green, b)),
    ] {
        for path in icon.paths {
            let points = path.iter().map(|&p| center + Vec2::from(p)).collect();
            g.add(Shape::line(points, stroke));
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/transform_panel/markers.rs"]
mod tests;
