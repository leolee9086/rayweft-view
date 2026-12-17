//! 放置是一次导入意图。坐标属于松手时的文档，和之后移动的相机、确认按钮无关。
use crate::{ActiveModel, App};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};
use rayweft_view::{
    camera::Orbit,
    extract::RasterData,
    picking::Picking,
    scene::{Document, Node},
};
use serde_json::json;
use winit::event::{MouseButton, WindowEvent};

#[derive(Clone, Copy, Debug)]
pub struct Anchor {
    pub document: u64,
    pub point: Vec3,
    pub normal: Vec3,
    pub source: &'static str,
    // 尺寸未知时标识落点，屏幕上约占短边的十分之一，绝不写回模型。
    marker: f32,
}

impl Anchor {
    fn at(
        model: &mut ActiveModel,
        picking: &Picking,
        size: [u32; 2],
        pixel: [f32; 2],
    ) -> Result<Self> {
        let camera = model.camera;
        let dir = Picking::direction(camera, size, pixel)?;
        let eye = camera.eye();
        let (point, normal, source) = match picking.ray(&mut model._document.world, eye, dir) {
            Some(hit) => (hit.position, hit.normal, "surface"),
            None => fallback(camera, dir),
        };
        let depth = (point - eye).dot(camera.rotation() * Vec3::NEG_Z);
        ensure!(point.is_finite() && depth > 0., "无效落点");
        Ok(Self {
            document: model.id,
            point,
            normal,
            source,
            marker: depth * (0.5 * camera.vertical_fov().to_radians()).tan() * 0.18,
        })
    }

    /// AABB 对支撑平面的投影半径。水平面底心贴合，立面背面贴合，保留原旋转和比例。
    fn centre(self, extent: Vec3) -> Vec3 {
        self.point + self.normal * self.normal.abs().dot(extent * 0.5)
    }

    pub fn place(self, doc: &mut Document, raster: &mut RasterData) -> Result<()> {
        let extent = raster.max - raster.min;
        let delta = self.centre(extent) - (raster.min + 0.5 * extent);
        let offset = Mat4::from_translation(delta);
        ensure!(
            (raster.min + delta).is_finite() && (raster.max + delta).is_finite(),
            "放置后模型范围溢出"
        );
        // 源世界尚未发布。根节点只平移一次，子节点维持局部关系。光栅与光追共享世界矩阵。
        for mut node in doc.world.query::<&mut Node>().iter_mut(&mut doc.world) {
            if node.parent.is_none() {
                node.local = offset * node.local;
            }
            node.global = offset * node.global;
            ensure!(node.global.is_finite(), "放置后实体变换溢出");
        }
        for (t, id) in raster.transforms.iter_mut().zip(&raster.entities) {
            *t = doc
                .world
                .get::<Node>(*id)
                .context("放置的网格节点缺失")?
                .global
                .to_cols_array_2d();
        }
        raster.min += delta;
        raster.max += delta;
        Ok(())
    }
}

fn fallback(cam: Orbit, dir: Vec3) -> (Vec3, Vec3, &'static str) {
    // 鼠标朝向空白处。近处地面优先，平视、仰视或地平线附近用观察目标深度。
    let eye = cam.eye();
    let view_t = cam.distance() / dir.dot(cam.rotation() * Vec3::NEG_Z);
    if dir.y.abs() > 1e-5 {
        let t = -eye.y / dir.y;
        if t > 0. && t <= 4. * view_t {
            return (eye + t * dir, Vec3::Y, "ground");
        }
    }
    (eye + view_t * dir, Vec3::Y, "focus")
}

#[derive(Clone, Copy)]
pub struct Preview {
    pub ticket: u64,
    pub anchor: Anchor,
    pub size: Option<Vec3>,
    pub exact: bool,
    pub dragging: bool,
    pub presented: bool,
}

impl Preview {
    pub fn new(ticket: u64, anchor: Anchor) -> Self {
        Self {
            ticket,
            anchor,
            size: None,
            exact: false,
            dragging: false,
            presented: false,
        }
    }
    pub fn dimensions(&mut self, extent: Vec3, exact: bool) {
        if extent.is_finite() && extent.min_element() >= 0. {
            self.size = Some(extent);
            self.exact = exact;
            self.presented = false;
        }
    }
    pub fn can_commit(self, waited: std::time::Duration) -> bool {
        !self.dragging && (self.presented || waited >= std::time::Duration::from_millis(200))
    }

    pub fn state(&self) -> serde_json::Value {
        json!({"ticket":self.ticket,"document":self.anchor.document,"position":self.anchor.point.to_array(),
          "normal":self.anchor.normal.to_array(),"source":self.anchor.source,"size":self.size.map(|s|s.to_array()),
          "exact":self.exact,"dragging":self.dragging,"presented":self.presented})
    }
}

// 不占用上一场景的深度缓冲，也不向 ECS 生成临时实体。所有坐标都由当前镜头重投影。
fn project(camera: Orbit, [w, h]: [u32; 2], p: Vec3) -> Option<egui::Pos2> {
    let v = camera.rotation().conjugate() * (p - camera.eye());
    if v.z >= -1e-6 || w == 0 || h == 0 {
        return None;
    }
    let f = -0.5 * h as f32 / ((camera.vertical_fov().to_radians() * 0.5).tan() * v.z);
    let pos = egui::pos2(0.5 * w as f32 + f * v.x, 0.5 * h as f32 - f * v.y);
    pos.is_finite().then_some(pos)
}

impl Preview {
    pub fn paint(self, ctx: &egui::Context, camera: Orbit, size: [u32; 2]) {
        use egui::{Align2, Color32, FontId, LayerId, Order, Stroke, vec2};
        let scale = ctx.pixels_per_point();
        let to_screen = |p| project(camera, size, p).map(|p| p / scale);
        let Some(pin) = to_screen(self.anchor.point) else {
            return;
        };
        let painter = ctx.layer_painter(LayerId::new(
            Order::Foreground,
            egui::Id::new("import-placement"),
        ));
        let accent = if self.dragging {
            Color32::WHITE
        } else {
            Color32::from_rgb(50, 222, 202)
        };
        let dark = Color32::from_black_alpha(205);
        let viewport = ctx.content_rect();
        let draw_box = |extent: Vec3| {
            let centre = self.anchor.centre(extent);
            let corners: [_; 8] = std::array::from_fn(|i| {
                let s = |axis| if i & axis == 0 { -0.5 } else { 0.5 };
                to_screen(centre + extent * Vec3::new(s(1), s(2), s(4)))
            });
            for i in 0..8 {
                for axis in [1, 2, 4] {
                    if i & axis != 0 {
                        continue;
                    }
                    if let (Some(a), Some(b)) = (corners[i], corners[i | axis]) {
                        painter.line_segment([a, b], Stroke::new(3., dark));
                        painter.line_segment([a, b], Stroke::new(1.4, accent));
                    }
                }
            }
            // 极大或极小的外框可能完全落在视野之外或缩成一个点。
            let mut bounds = egui::Rect::NOTHING;
            for corner in corners.iter().flatten() {
                bounds.extend_with(*corner);
            }
            corners.iter().flatten().any(|p| viewport.contains(*p))
                && bounds.width().max(bounds.height()) >= 26.
        };
        if !self.size.is_some_and(draw_box) {
            draw_box(Vec3::splat(self.anchor.marker));
        }
        painter.circle_filled(pin, 10., dark);
        painter.circle_stroke(pin, 8., Stroke::new(2., accent));
        painter.circle_filled(pin, 3., accent);
        let label = match self.size {
            None => "定位中 · 拖动圆点调整".to_owned(),
            Some(v) => format!(
                "{}{:.2} × {:.2} × {:.2} m · 拖动圆点调整",
                if self.exact { "" } else { "约 " },
                v.x,
                v.y,
                v.z
            ),
        };
        let galley = painter.layout_no_wrap(label, FontId::proportional(13.), Color32::WHITE);
        let safe = viewport.shrink(6.);
        let rect = if pin.y + 15. + galley.size().y > safe.bottom() {
            Align2::CENTER_BOTTOM.anchor_size(pin - vec2(0., 15.), galley.size())
        } else {
            Align2::CENTER_TOP.anchor_size(pin + vec2(0., 15.), galley.size())
        };
        let pos = rect.min.min(safe.max - rect.size()).max(safe.min);
        painter.rect_filled(
            egui::Rect::from_min_size(pos, galley.size()).expand(4.),
            4.,
            dark,
        );
        painter.galley(pos, galley, Color32::WHITE);
    }
}

impl App {
    pub fn anchor(&mut self, pixel: [f32; 2]) -> Result<Anchor> {
        let model = self.active.as_mut().context("等待首个模型")?;
        let size = self.view.as_ref().context("等待视口")?.window.inner_size();
        Anchor::at(model, &self.picking, [size.width, size.height], pixel)
    }

    pub fn adjust_placement(&mut self, ticket: u64, pixel: [f32; 2]) -> Result<()> {
        ensure!(
            self.imports.preview.is_some_and(|p| p.ticket == ticket),
            "放置已结束"
        );
        let anchor = self.anchor(pixel)?;
        let p = self.imports.preview.as_mut().unwrap();
        ensure!(p.anchor.document == anchor.document, "文档已切换");
        p.anchor = anchor;
        p.presented = false;
        self.view.as_ref().unwrap().window.request_redraw();
        Ok(())
    }

    pub fn placement_event(&mut self, event: &WindowEvent) -> bool {
        let (Some(p), Some(v), Some(m)) = (self.imports.preview.as_mut(), &self.view, &self.active)
        else {
            return false;
        };
        let size = v.window.inner_size();
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.imports.cursor = Some(*position);
                if p.dragging {
                    let ticket = p.ticket;
                    let pixel = [position.x as f32, position.y as f32];
                    if let Err(e) = self.adjust_placement(ticket, pixel) {
                        eprintln!("调整落点 {e}");
                    }
                    return true;
                }
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } if state.is_pressed() => {
                let mouse = self.imports.cursor.or(self.pointer.last);
                let pin = project(m.camera, [size.width, size.height], p.anchor.point);
                if let (Some(mouse), Some(pin)) = (mouse, pin)
                    && pin.distance(egui::pos2(mouse.x as f32, mouse.y as f32))
                        <= 14. * v.window.scale_factor() as f32
                {
                    self.pointer = Default::default();
                    p.dragging = true;
                    v.window.request_redraw();
                    return true;
                }
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                ..
            }
            | WindowEvent::Focused(false)
                if p.dragging =>
            {
                p.dragging = false;
                self.pointer = Default::default();
                v.window.request_redraw();
                return matches!(event, WindowEvent::MouseInput { .. });
            }
            WindowEvent::CursorLeft { .. } => self.imports.cursor = None,
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(normal: Vec3) -> Anchor {
        Anchor {
            document: 1,
            point: Vec3::ZERO,
            normal,
            source: "surface",
            marker: 1.,
        }
    }

    #[test]
    fn support_plane_and_pointer_round_trip() -> Result<()> {
        let size = Vec3::new(4., 6., 8.);
        assert_eq!(anchor(Vec3::Y).centre(size), Vec3::Y * 3.);
        assert_eq!(anchor(-Vec3::Z).centre(size), -Vec3::Z * 4.);
        let normal = Vec3::new(-1., 1., 0.).normalize();
        let contact = anchor(normal).centre(size) + Vec3::new(2., -3., 4.);
        assert!(contact.dot(normal).abs() < 1e-5);
        let cam =
            Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).look_at(Vec3::new(0., 2., 6.), Vec3::ZERO)?;
        for (pixel, expected) in [([750., 490.], "ground"), ([300., 12.], "focus")] {
            let dir = Picking::direction(cam, [1000, 650], pixel)?;
            let (p, _, source) = fallback(cam, dir);
            assert_eq!(source, expected);
            if expected == "ground" {
                assert!(p.y.abs() < 1e-5);
            }
            let projected = project(cam, [1000, 650], p).unwrap();
            assert!(projected.distance(egui::pos2(pixel[0], pixel[1])) < 0.001);
        }
        Ok(())
    }

    #[test]
    fn exact_bounds_wait_for_release_even_when_hidden() {
        use std::time::Duration;
        let mut p = Preview::new(7, anchor(Vec3::Y));
        p.dimensions(Vec3::ONE, false);
        p.presented = true;
        p.dragging = true;
        p.dimensions(Vec3::splat(2.), true);
        assert!(!p.presented && p.exact);
        assert!(!p.can_commit(Duration::from_secs(5)));
        p.presented = true;
        assert!(!p.can_commit(Duration::ZERO));
        p.dragging = false;
        assert!(p.can_commit(Duration::ZERO));
        p.presented = false;
        assert!(!p.can_commit(Duration::ZERO));
        assert!(p.can_commit(Duration::from_millis(200)));
    }
}
