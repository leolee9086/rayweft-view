//! 仅消费主视口的呈现事件。插件不持有窗口或 GPU，也不安排下一帧。
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use egui::{Color32, FontId, Id, LayerId, Order, vec2};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub struct StatusOverlayPlugin;
pub struct Overlays;
impl Service for Overlays {
    const NAME: &'static str = "rayweft/status-overlay";
}
impl Plugin for StatusOverlayPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let _service = ctx.provide(Arc::new(Overlays))?;
        Ok(())
    }
}
impl Overlays {
    pub fn for_window(&self) -> Overlay {
        Overlay {
            enabled: true,
            meter: Meter::default(),
            label: None,
        }
    }
}

#[derive(Default)]
struct Meter {
    // 窗口首帧只作起点；N+1 次成功呈现才有 N 个完整间隔。
    window: Option<(Instant, Instant, u32)>,
    tenths: Option<u32>,
    presented: u64,
}
impl Meter {
    fn sample(&mut self, now: Instant, idle: bool) {
        self.presented += 1;
        let (start, last, count) = self.window.get_or_insert((now, now, 0));
        if now.duration_since(*last) > Duration::from_secs(1) {
            // 最小化、切模型和恢复窗口的长停顿不是一串慢帧。
            self.window = Some((now, now, 0));
            self.tenths = None;
        } else if now > *last {
            *last = now;
            *count += 1;
            let elapsed = now.duration_since(*start);
            if elapsed >= Duration::from_millis(250) {
                self.tenths =
                    Some((10. * f64::from(*count) / elapsed.as_secs_f64()).round() as u32);
                self.window = Some((now, now, 0));
            }
        }
        if idle {
            self.window = None;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Continuous,
    OnDemand,
    Settled,
}

struct Label {
    key: (Option<u32>, Activity, u32),
    galley: Arc<egui::Galley>,
}

pub struct Overlay {
    enabled: bool,
    meter: Meter,
    label: Option<Label>,
}
impl Overlay {
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn fps(&self) -> Option<f64> {
        self.meter.tenths.map(|v| v as f64 / 10.)
    }
    pub fn count(&self) -> u64 {
        self.meter.presented
    }
    pub fn set_enabled(&mut self, value: bool) {
        if self.enabled != value {
            self.enabled = value;
            self.meter = Meter::default();
            self.label = None;
        }
    }
    pub fn controls(&mut self, ui: &mut egui::Ui) -> bool {
        let mut show = self.enabled;
        let changed = ui
            .checkbox(&mut show, "显示帧率（FPS）")
            .on_hover_text("只统计主视口提交的帧。累积结束后显示末次读数，不为测量而重绘。")
            .changed();
        if changed {
            self.set_enabled(show);
        }
        changed
    }
    pub fn presented(&mut self, activity: Activity) {
        if self.enabled {
            self.meter
                .sample(Instant::now(), activity == Activity::Settled);
        }
    }
    pub fn paint(&mut self, ctx: &egui::Context, activity: Activity) {
        if !self.enabled {
            return;
        }
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("view-fps")));
        let key = (
            self.meter.tenths,
            activity,
            ctx.pixels_per_point().to_bits(),
        );
        // 同一 egui 上下文内复用已排版的字形。只画形状，不注册点击/悬停区域。
        let label = match &self.label {
            Some(label) if label.key == key => label,
            _ => {
                let prefix = match activity {
                    Activity::Continuous => "",
                    Activity::Settled => "已静止 · 末次 ",
                    Activity::OnDemand => "按需 · ",
                };
                let text = match key.0 {
                    Some(t) => format!("{prefix}{}.{:01} FPS", t / 10, t % 10),
                    None => format!("{prefix}-- FPS"),
                };
                self.label.insert(Label {
                    key,
                    galley: painter.layout_no_wrap(text, FontId::monospace(13.), Color32::WHITE),
                })
            }
        };
        let size = label.galley.size();
        let pos = ctx.content_rect().right_bottom() - size - vec2(20., 16.);
        painter.rect_filled(
            egui::Rect::from_min_size(pos, size).expand2(vec2(8., 4.)),
            5.,
            Color32::from_black_alpha(175),
        );
        painter.galley(pos, label.galley.clone(), Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_intervals_and_uses_elapsed_time() {
        let mut m = Meter::default();
        let at = Instant::now();
        for ms in [0, 20, 40, 100, 130, 249] {
            m.sample(at + Duration::from_millis(ms), false);
        }
        assert_eq!(m.tenths, None);
        m.sample(at + Duration::from_millis(300), false);
        assert_eq!(m.tenths, Some(200));
        assert_eq!(m.presented, 7);
    }
    #[test]
    fn settle_and_resume_exclude_wait() {
        let mut m = Meter::default();
        let at = Instant::now();
        for n in 0..=25 {
            m.sample(at + Duration::from_millis(n * 10), n == 25);
        }
        assert_eq!(m.tenths, Some(1000));
        for n in 0..=15 {
            m.sample(at + Duration::from_millis(5000 + n * 20), false);
        }
        assert_eq!(m.tenths, Some(500));
        m.sample(at + Duration::from_secs(12), false);
        assert_eq!(m.tenths, None);
    }
    #[test]
    fn switches_and_windows_are_independent() {
        let mut a = Overlays.for_window();
        let b = Overlays.for_window();
        a.presented(Activity::Continuous);
        assert_eq!((a.count(), b.count()), (1, 0));
        a.set_enabled(false);
        a.presented(Activity::Continuous);
        assert_eq!(a.count(), 0);
        assert!(b.enabled());
    }
    #[test]
    fn paint_is_passive_and_reuses_layout() {
        let ctx = egui::Context::default();
        let mut a = Overlays.for_window();
        let draw = |a: &mut Overlay| {
            ctx.run_ui(Default::default(), |ui| {
                a.paint(ui.ctx(), Activity::Continuous)
            })
        };
        // egui 首次初始化视口和字体时本身会安排后续帧；在空白对照稳定后比较。
        let blank = egui::Context::default();
        let mut baseline = Duration::ZERO;
        for _ in 0..6 {
            let _ = draw(&mut a);
            let empty = blank.run_ui(Default::default(), |_| {});
            baseline = empty.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert_eq!(baseline, Duration::MAX);
        let old = a.label.as_ref().unwrap().galley.clone();
        let out = draw(&mut a);
        assert!(Arc::ptr_eq(&old, &a.label.unwrap().galley));
        assert_eq!(
            out.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            Duration::MAX
        );
        assert!(!out.shapes.is_empty());
    }
}
