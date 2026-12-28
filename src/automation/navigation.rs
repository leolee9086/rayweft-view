//! 轨道、飞行、行走始终使用同一台 Orbit。只改世界位姿，不改变镜头、轨道距离和近远面策略。
use super::{App, Arc, Binding, Commands, Context, K, M, Main, Output, Scope, Trigger, key, mouse};
use crate::input::{Pulse, wheel};
use anyhow::{Context as _, Result, ensure};
use glam::{Quat, Vec3};
use rayweft_view::camera::Orbit;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Instant;

#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    #[default]
    Orbit,
    Fly,
    Walk,
}
impl Mode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Orbit => "轨道",
            Self::Fly => "飞行",
            Self::Walk => "行走",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Navigation {
    pub mode: Mode,
    pub speed: f32,
}
impl Default for Navigation {
    fn default() -> Self {
        Self {
            mode: Mode::Orbit,
            speed: 2.,
        }
    }
}
impl Navigation {
    pub fn adjust(&mut self, steps: f32) {
        self.speed = (self.speed * 2_f32.powf(steps * 0.5)).clamp(0.01, 1000.);
    }
    pub fn ui(&mut self, ui: &mut egui::Ui, boost: bool) {
        egui::ComboBox::from_id_salt("navigation-mode")
            .selected_text(self.mode.title())
            .width(72.)
            .show_ui(ui, |ui| {
                for mode in [Mode::Orbit, Mode::Fly, Mode::Walk] {
                    ui.selectable_value(&mut self.mode, mode, mode.title());
                }
            });
        if self.mode != Mode::Orbit {
            let step = (self.speed * 0.012).max(0.005);
            ui.add(
                egui::DragValue::new(&mut self.speed)
                    .speed(step)
                    .range(0.01..=1000.)
                    .suffix(" m/s"),
            )
            .on_hover_text("拖动或双击输入基础速度。行走保持当前高度，不检测碰撞。");
            if boost {
                ui.colored_label(
                    egui::Color32::LIGHT_GREEN,
                    format!("×4 · {:.2} m/s", self.speed * 4.),
                );
            }
        }
    }
    pub fn advance(
        self,
        c: &mut Orbit,
        mut axes: Vec3,
        boosted: bool,
        dt: f32,
    ) -> anyhow::Result<bool> {
        if self.mode == Mode::Orbit {
            return Ok(false);
        }
        let speed = self.speed * if boosted { 4. } else { 1. };
        if self.mode == Mode::Walk {
            axes.y = 0.;
        }
        if axes == Vec3::ZERO {
            return Ok(false);
        }
        let q = c.rotation();
        let forward = q * Vec3::NEG_Z;
        // 顶视或底视也有稳定的水平朝向；视线俯仰不降低行走速度。
        let flat = horizontal_forward(q);
        let right = flat.cross(Vec3::Y);
        let front = if self.mode == Mode::Walk {
            flat
        } else {
            forward
        };
        let dir = (right * axes.x + Vec3::Y * axes.y + front * axes.z).normalize_or_zero();
        let eye = c.eye() + dir * speed * dt;
        *c = c.with_pose(eye, q, c.distance())?;
        Ok(true)
    }
}
fn horizontal_forward(q: Quat) -> Vec3 {
    let f = q * Vec3::NEG_Z;
    let planar = Vec3::new(f.x, 0., f.z);
    if planar.length_squared() > 1e-8 {
        return planar.normalize();
    }
    let r = q * Vec3::X;
    Vec3::new(r.z, 0., -r.x).normalize_or(Vec3::NEG_Z)
}
pub(super) fn look(c: &mut Orbit, dx: f32, dy: f32) -> anyhow::Result<()> {
    let q = c.rotation();
    let flat = horizontal_forward(q);
    let yaw = (-flat.x).atan2(-flat.z) - dx * 0.005;
    let pitch = ((q * Vec3::NEG_Z).y.clamp(-1., 1.).asin() - dy * 0.005).clamp(-1.562, 1.562);
    *c = c.with_pose(
        c.eye(),
        Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch),
        c.distance(),
    )?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Clock(Option<Instant>);
impl Clock {
    pub fn tick(&mut self, active: bool) -> f32 {
        if !active {
            self.0 = None;
            return 0.;
        }
        let t = Instant::now();
        self.0
            .replace(t)
            .map_or(0., |last| t.duration_since(last).as_secs_f32().min(0.1))
    }
}
impl Mode {
    pub fn id(self) -> &'static str {
        match self {
            Self::Orbit => "orbit",
            Self::Fly => "fly",
            Self::Walk => "walk",
        }
    }
}
pub(crate) const SCENE: Scope = Scope::modes("视口 · 场景", &["orbit", "fly", "walk"]);
const ORBIT: Scope = Scope::modes("轨道", &["orbit"]);
const TRAVEL: Scope = Scope::modes("飞行 / 行走", &["fly", "walk"]);
const FLY: Scope = Scope::modes("飞行", &["fly"]);
struct Axis(Vec3);
struct Boost;
impl App {
    pub(crate) fn set_navigation(&mut self, nav: Navigation) {
        if self.navigation.mode != nav.mode {
            self.input.interrupt();
            self.clock.tick(false);
        }
        self.navigation = nav;
        if let Some(v) = &mut self.view {
            if let Some(p) = &mut v.panel {
                p.navigation = nav;
                p.request_nav = None;
            }
            v.window.request_redraw();
        }
    }
    pub(crate) fn navigation_tick(&mut self) -> Result<()> {
        if let Some(nav) = self
            .view
            .as_mut()
            .and_then(|v| v.panel.as_mut()?.request_nav.take())
        {
            self.set_navigation(nav);
        }
        let axes: Vec3 = self.input.states::<Axis>().map(|a| a.0).sum();
        let boost = self.input.states::<Boost>().next().is_some();
        let moving =
            axes != Vec3::ZERO && self.active.is_some() && self.navigation.mode != Mode::Orbit;
        let dt = self.clock.tick(moving);
        if let Some(v) = &mut self.view {
            if let Some(p) = &mut v.panel {
                p.navigation = self.navigation;
                p.boost = boost;
            }
            if moving && let Some(m) = &mut self.active {
                self.navigation.advance(&mut m.camera, axes, boost, dt)?;
                v.window.request_redraw();
            }
        }
        Ok(())
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NavigationRequest {
    mode: Option<Mode>,
    speed: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Drag {
    document: u64,
    /// 水平增量（像素）
    dx: f32,
    /// 垂直增量（像素）
    dy: f32,
}
fn delta(dx: f32, dy: f32) -> Result<Pulse> {
    ensure!(dx.abs() <= 10000. && dy.abs() <= 10000., "相机增量过大");
    Ok(Pulse::Drag(dx, dy))
}
fn drag(p: Drag) -> Result<(Option<u64>, Pulse)> {
    Ok((Some(p.document), delta(p.dx, p.dy)?))
}
pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    bus.register(
        ctx,
        "camera_navigation",
        "查询或设置导航模式和基础速度（米/秒），保持当前机位",
        move |p: NavigationRequest| {
            let h = h.clone();
            async move {
                h.ask(move |a| {
                    let mut nav = a.navigation;
                    if let Some(mode) = p.mode {
                        nav.mode = mode;
                    }
                    if let Some(speed) = p.speed {
                        ensure!((0.01..=1000.).contains(&speed), "速度须为 0.01–1000 m/s");
                        nav.speed = speed;
                    }
                    a.set_navigation(nav);
                    let eye = a.active.as_ref().map(|m| m.camera.eye().to_array());
                    Ok(Output::Json(
                        json!({"mode":nav.mode,"speed":nav.speed,"eye":eye}),
                    ))
                })
                .await
            }
        },
    )?;
    for (name, title, mode, k) in [
        ("mode_orbit", "切换到轨道", Mode::Orbit, K::Digit1),
        ("mode_fly", "切换到飞行", Mode::Fly, K::Digit2),
        ("mode_walk", "切换到行走", Mode::Walk, K::Digit3),
    ] {
        host.bind(
            ctx,
            bus,
            name,
            Binding::on(
                title,
                SCENE,
                Trigger::Press,
                [key(k)],
                move |a: &mut App, _| {
                    a.set_navigation(Navigation {
                        mode,
                        ..a.navigation
                    });
                    Ok(())
                },
            ),
            super::press,
        )?;
    }
    host.bind(
        ctx,
        bus,
        "camera_fit",
        Binding::on(
            "完整显示场景",
            SCENE,
            Trigger::Press,
            [key(K::KeyF)],
            |a: &mut App, _| {
                {
                    let m = a.active.as_mut().context("等待模型")?;
                    let size = a.view.as_ref().context("等待窗口")?.window.inner_size();
                    m.camera = m.camera.refit(
                        m.min,
                        m.max,
                        size.width.max(1) as f32 / size.height.max(1) as f32,
                    );
                }
                Ok(())
            },
        ),
        super::press_document,
    )?;
    for (up, zid, ztitle, sid, stitle) in [
        (true, "camera_near", "拉近", "camera_faster", "调高速度"),
        (false, "camera_far", "拉远", "camera_slower", "调低速度"),
    ] {
        let sign = if up { 1. } else { -1. };
        host.bind(
            ctx,
            bus,
            zid,
            Binding::on(
                ztitle,
                ORBIT,
                Trigger::Press,
                [wheel(up)],
                move |a: &mut App, p| {
                    if let Pulse::Press(n) = p
                        && let Some(m) = &mut a.active
                    {
                        m.camera.zoom(sign * n);
                    }
                    Ok(())
                },
            ),
            super::press_document,
        )?;
        host.bind(
            ctx,
            bus,
            sid,
            Binding::on(
                stitle,
                TRAVEL,
                Trigger::Press,
                [wheel(up)],
                move |a: &mut App, p| {
                    if let Pulse::Press(n) = p {
                        let mut nav = a.navigation;
                        nav.adjust(sign * n);
                        a.set_navigation(nav);
                    }
                    Ok(())
                },
            ),
            super::press,
        )?;
    }
    for (name, title, k, v, scope) in [
        ("camera_forward", "向前", K::KeyW, Vec3::Z, TRAVEL),
        ("camera_backward", "向后", K::KeyS, Vec3::NEG_Z, TRAVEL),
        ("camera_left", "向左", K::KeyA, Vec3::NEG_X, TRAVEL),
        ("camera_right", "向右", K::KeyD, Vec3::X, TRAVEL),
        ("camera_up", "上升", K::KeyE, Vec3::Y, FLY),
        ("camera_down", "下降", K::KeyQ, Vec3::NEG_Y, FLY),
    ] {
        Binding::state(title, scope, Trigger::Hold, [key(k)], Axis(v)).mount_local_only(
            ctx,
            bus,
            name,
            "需按住、每帧积分与失焦释放；指定位姿请用 camera_view",
        )?;
    }
    Binding::state(
        "临时四倍速",
        TRAVEL,
        Trigger::Hold,
        [key(K::ShiftLeft)],
        Boost,
    )
    .mount_local_only(
        ctx,
        bus,
        "camera_boost",
        "只在键按住期间临时加速，基础速度用 camera_navigation",
    )?;
    host.bind(
        ctx,
        bus,
        "camera_pan",
        Binding::on(
            "平移相机",
            ORBIT,
            Trigger::Drag,
            [mouse(M::Right)],
            |a: &mut App, p| {
                if let Pulse::Drag(x, y) = p {
                    let height = a
                        .view
                        .as_ref()
                        .context("等待窗口")?
                        .window
                        .inner_size()
                        .height;
                    ensure!(height > 0, "视口已最小化");
                    a.active
                        .as_mut()
                        .context("等待模型")?
                        .camera
                        .pan(x, y, height as f32);
                }
                Ok(())
            },
        ),
        drag,
    )?;
    host.bind(
        ctx,
        bus,
        "camera_look",
        Binding::on(
            "原地转头",
            TRAVEL,
            Trigger::Drag,
            [mouse(M::Right)],
            |a: &mut App, p| {
                if let Pulse::Drag(x, y) = p {
                    let m = a.active.as_mut().context("等待模型")?;
                    look(&mut m.camera, x, y)?;
                }
                Ok(())
            },
        ),
        drag,
    )?;
    host.bind(
        ctx,
        bus,
        "camera_orbit",
        Binding::on(
            "轨道旋转",
            ORBIT,
            Trigger::Drag,
            [mouse(M::Left)],
            |a: &mut App, p| {
                if let Pulse::Drag(x, y) = p {
                    a.active.as_mut().context("等待模型")?.camera.rotate(x, y);
                }
                Ok(())
            },
        ),
        |p: super::Orbit| Ok((p.document, delta(p.dx, p.dy)?)),
    )?;
    // 右键点击与上面的右键拖拽共用 Input 的阈值分流，不能绕过绑定的作用域和改键。
    crate::viewport_context::register(ctx, bus)
}

#[cfg(test)]
#[path = "../../tests/unit/automation/navigation.rs"]
mod tests;
