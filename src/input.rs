pub(crate) mod commands;
mod settings;
use cordis_commands::{Commands, Route, Source};
pub(crate) use rayweft_view::binding::*;
use settings::{Settings, labels};
use std::sync::Arc;
use winit::{dpi::PhysicalPosition, event::WindowEvent};

struct Row {
    route: Arc<Route>,
    keys: Vec<Chord>,
}
impl Row {
    fn spec(&self) -> &Binding {
        self.route
            .local::<Binding>()
            .expect("只收取带本地绑定的路由")
    }
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gesture {
    #[default]
    None,
    Start,
    Release,
    Cancel,
}
struct Held {
    keys: Vec<Button>,
    route: Arc<Route>,
}
impl Drop for Held {
    fn drop(&mut self) {
        spec(&self.route).held(false)
    }
}
fn spec(route: &Route) -> &Binding {
    route.local::<Binding>().expect("绑定路由")
}
struct PointerPress {
    key: Button,
    origin: PhysicalPosition<f64>,
    click: Option<Arc<Route>>,
    drag: Option<Arc<Route>>,
    moved: bool,
}
pub(crate) struct Input {
    bus: Arc<Commands>,
    changes: tokio::sync::watch::Receiver<()>,
    rows: Vec<Row>,
    pub(crate) menu: crate::viewport_context::Contributions,
    settings: Settings,
    commands: commands::Page,
    show_commands: bool,
    detector: Detector,
    held: Vec<Held>,
    press: Option<PointerPress>,
    // 最近一次真实点击的按下点；松开时消费，供视口右键使用按下位置而不是松开位置。
    last_click: Option<PhysicalPosition<f64>>,
    capture: Option<(Scope, Button)>,
    pub tools: Detector,
    pub document: Option<u64>,
}
impl crate::App {
    pub(crate) fn shortcuts_ui(&mut self, ui: &mut egui::Ui) {
        let input = &mut self.input;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut input.show_commands, false, "快捷键与鼠标");
            if ui
                .selectable_value(&mut input.show_commands, true, "全部命令")
                .changed()
            {
                input.settings.stop();
            }
        });
        ui.separator();
        if input.show_commands {
            if let Some(request) = input.commands.show(ui) {
                let proxy = self.proxy.clone();
                // 事件线程绝不等待命令；Main::ask 可能正在等待这个线程处理文档。
                request.start(&self.command_runtime, input.bus.clone(), move |reply| {
                    let _ = proxy.send_event(crate::Message::Execute(Box::new(move |app| {
                        app.input.commands.finish(reply);
                        app.windows.refresh("shortcuts");
                    })));
                });
            }
            return;
        }
        let Some(write) = input.settings.show(ui, &input.rows) else {
            return;
        };
        let queued = self.app_file_work(
            crate::files::Lane::Write,
            move || write.write(),
            Self::shortcuts_saved,
        );
        if let Err(e) = queued {
            self.shortcuts_saved(Err(e));
        }
    }

    fn shortcuts_saved(&mut self, outcome: anyhow::Result<settings::Overrides>) {
        if self.input.settings.finish(&mut self.input.rows, outcome) {
            self.reset_input();
            if let Some(view) = &self.view {
                view.window.request_redraw();
            }
        }
        self.windows.refresh("shortcuts");
    }
}

impl Input {
    pub fn cancel_pointer(&mut self) {
        self.press = None;
        self.last_click = None;
    }
    pub fn forget(&mut self, area: Scope) {
        if self.capture.is_some_and(|(scope, _)| scope == area) {
            self.capture = None;
        }
    }
    pub fn new(bus: Arc<Commands>) -> Self {
        Self::with_settings(bus, Settings::load())
    }
    fn with_settings(bus: Arc<Commands>, settings: Settings) -> Self {
        let mut s = Self {
            changes: bus.subscribe(),
            bus,
            rows: vec![],
            menu: Default::default(),
            settings,
            commands: Default::default(),
            show_commands: false,
            detector: Detector::default(),
            held: vec![],
            press: None,
            last_click: None,
            tools: Detector::default(),
            capture: None,
            document: None,
        };
        s.refresh();
        s
    }
    pub fn notifications(&self) -> tokio::sync::watch::Receiver<()> {
        self.changes.clone()
    }
    fn refresh(&mut self) -> bool {
        self.changes.borrow_and_update();
        let routes = self.bus.list(Source::Local);
        self.commands.refresh(&routes);
        self.menu.refresh(&routes);
        let mut rows: Vec<_> = routes
            .into_iter()
            .filter(|r| r.local::<Binding>().is_some())
            .map(|route| Row {
                route,
                keys: vec![],
            })
            .collect();
        rows.sort_by_key(|r| (r.spec().scope.label(), r.spec().title));
        // 同一命令表还包含无键鼠绑定的服务。它们变更时不要打断移动或录制。
        if rows.len() == self.rows.len()
            && rows
                .iter()
                .zip(&self.rows)
                .all(|(a, b)| Arc::ptr_eq(&a.route, &b.route))
        {
            return false;
        }
        self.rows = rows;
        self.settings.sync(&mut self.rows);
        self.clear();
        true
    }
    pub fn clear(&mut self) {
        self.held.clear();
        self.press = None;
        self.last_click = None;
        self.capture = None;
        self.detector = Detector::default();
        self.tools = Detector::default();
    }
    pub fn sync(&mut self) -> bool {
        self.changes.has_changed().unwrap_or(false) && self.refresh()
    }
    pub fn signal(&mut self, e: &WindowEvent) -> Option<Stroke> {
        self.detector.event(e)
    }
    pub fn interrupt(&mut self) {
        self.held.clear();
        self.press = None;
        self.last_click = None;
        self.capture = None;
    }
    // 同步由窗口宿主负责；查询不消费通知，避免遗漏宿主侧的捕获释放。
    pub fn describe(&self) -> serde_json::Value {
        let rows: Vec<_> = self
            .rows
            .iter()
            .map(|r| {
                let b = r.spec();
                serde_json::json!({
                    "name": r.route.name, "title": b.title, "scope": b.scope.label(),
                    "trigger": b.trigger.label(), "editable": b.trigger.editable(),
                    "keys": labels(&r.keys), "default": labels(&b.defaults),
                    "local_only_reason": r.route.only.map(|only| only.reason),
                })
            })
            .collect();
        serde_json::Value::Array(rows)
    }

    pub fn recording(&mut self, e: &WindowEvent) -> bool {
        self.settings.record_event(e)
    }
    pub fn close_settings(&mut self) {
        self.settings.stop();
    }
    pub fn states<T: 'static>(&self) -> impl Iterator<Item = &T> {
        self.held.iter().filter_map(|h| spec(&h.route).data::<T>())
    }
    pub fn hint(&self, name: &str) -> String {
        self.rows
            .iter()
            .find(|r| r.route.name == name)
            .map_or_else(|| "未启用".into(), |r| labels(&r.keys))
    }
    pub fn local(&self, scope: Scope, s: Option<Stroke>) -> Option<Arc<Route>> {
        let s = s.filter(|s| s.down)?;
        self.rows
            .iter()
            .find(|r| r.spec().scope == scope && r.keys.contains(&s.chord))
            .map(|r| r.route.clone())
    }
    pub fn capture(&mut self, scope: Scope, s: Option<Stroke>) {
        self.capture = s.map(|s| (scope, s.chord.key));
    }
    pub fn gesture(
        &mut self,
        scope: Scope,
        cancel: Option<Scope>,
        signal: Option<Stroke>,
    ) -> Gesture {
        let Some(s) = signal else {
            return Gesture::None;
        };
        if let Some((owner, key)) = self.capture {
            if owner != scope {
                return Gesture::None;
            }
            if !s.down && key == s.chord.key {
                self.capture = None;
                return Gesture::Release;
            }
            if let Some(r) = cancel.and_then(|area| self.local(area, signal))
                && let Some(&g) = spec(&r).data::<Gesture>()
            {
                self.capture = None;
                return g;
            }
            return Gesture::None;
        }
        self.local(scope, signal)
            .and_then(|r| spec(&r).data::<Gesture>().copied())
            .unwrap_or_default()
    }
    pub fn release(&mut self, key: Button) -> Option<Arc<Route>> {
        self.held.retain_mut(|h| {
            h.keys.retain(|k| *k != key);
            !h.keys.is_empty()
        });
        self.last_click = None;
        if self.press.as_ref().is_some_and(|p| p.key == key) {
            let press = self.press.take()?;
            if press.moved {
                return None;
            }
            if press.click.is_some() {
                self.last_click = Some(press.origin);
            }
            return press.click;
        }
        None
    }
    /// 刚松开的按钮若是未超过拖拽阈值的点击，返回按下时的物理像素位置。
    pub fn click_origin(&self) -> Option<PhysicalPosition<f64>> {
        self.last_click
    }
    pub fn context(&mut self, mode: &str) {
        self.held.retain(|h| spec(&h.route).scope.active(mode));
        if self.press.as_ref().is_some_and(|p| {
            p.drag
                .iter()
                .chain(&p.click)
                .any(|r| !spec(r).scope.active(mode))
        }) {
            self.press = None;
        }
    }
    pub fn press(
        &mut self,
        chord: Chord,
        mode: &str,
        pos: Option<PhysicalPosition<f64>>,
    ) -> Option<Arc<Route>> {
        let matches = |row: &Row, c| row.spec().scope.active(mode) && row.keys.contains(&c);
        let mut used = chord;
        if !self.rows.iter().any(|r| matches(r, chord)) {
            for h in &self.held {
                for key in &h.keys {
                    used.mods &= !key.modifier();
                }
            }
        }
        let mut gesture = PointerPress {
            key: chord.key,
            origin: pos.unwrap_or_default(),
            click: None,
            drag: None,
            moved: false,
        };
        let mut fire = None;
        for r in self.rows.iter().filter(|r| matches(r, used)) {
            let route = r.route.clone();
            match r.spec().trigger {
                Trigger::Hold => {
                    if let Some(h) = self.held.iter_mut().find(|h| Arc::ptr_eq(&h.route, &route)) {
                        if !h.keys.contains(&chord.key) {
                            h.keys.push(chord.key);
                        }
                    } else {
                        r.spec().held(true);
                        self.held.push(Held {
                            keys: vec![chord.key],
                            route,
                        })
                    }
                    break;
                }
                Trigger::Click if matches!(chord.key, Button::Mouse(_)) => {
                    gesture.click = Some(route)
                }
                Trigger::Drag => gesture.drag = Some(route),
                Trigger::Click | Trigger::Press => {
                    fire = Some(route);
                    break;
                }
                Trigger::Native(_) => {}
            }
        }
        if pos.is_some() && (gesture.click.is_some() || gesture.drag.is_some()) {
            self.press = Some(gesture)
        }
        fire
    }
    /// 超出点击阈值即中断双击配对，即便当前按键只绑定了点击而没有拖拽动作。
    pub fn dragging(&self) -> bool {
        self.press.as_ref().is_some_and(|p| p.moved)
    }
    pub fn motion(
        &mut self,
        last: PhysicalPosition<f64>,
        p: PhysicalPosition<f64>,
        scale: f64,
    ) -> Option<(Arc<Route>, f32, f32)> {
        let g = self.press.as_mut()?;
        let prev = if g.moved { last } else { g.origin };
        let (dx, dy) = (p.x - prev.x, p.y - prev.y);
        if !g.moved && g.click.is_some() && dx.hypot(dy) < 4. * scale {
            return None;
        }
        g.moved = true;
        Some((g.drag.clone()?, dx as f32, dy as f32))
    }
}

#[cfg(test)]
#[path = "../tests/unit/input/probe.rs"]
mod input_probe;

#[cfg(test)]
mod context_click_tests {
    use super::*;
    use winit::{dpi::PhysicalPosition, event::MouseButton};

    fn right() -> Chord {
        mouse(MouseButton::Right)
    }

    fn input() -> (tempfile::TempDir, Input) {
        let ctx = cordis::Context::new();
        let bus = Arc::new(Commands::default());
        let scope = Scope::modes("测试视口", &["orbit"]);
        Binding::listen("视口右键菜单", scope, Trigger::Click, [right()], |_| Ok(()))
            .mount_local_only(&ctx, &bus, "test.click", "测试点击")
            .unwrap();
        Binding::listen("平移相机", scope, Trigger::Drag, [right()], |_| Ok(()))
            .mount_local_only(&ctx, &bus, "test.drag", "测试拖拽")
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let input = Input::with_settings(bus, Settings::open(tmp.path().join("shortcuts.json")));
        (tmp, input)
    }

    #[test]
    fn right_click_fires_only_without_drag_and_keeps_press_origin() {
        let (_tmp, mut input) = input();
        let origin = PhysicalPosition::new(100.0, 80.0);
        assert!(input.press(right(), "orbit", Some(origin)).is_none());
        // 阈值内的抖动仍是点击，不提前触发平移。
        assert!(
            input
                .motion(origin, PhysicalPosition::new(103.0, 81.0), 1.0)
                .is_none()
        );
        let route = input
            .release(right().key)
            .expect("未拖动的右键应返回点击路由");
        assert_eq!(route.name, "test.click");
        assert_eq!(input.click_origin(), Some(origin));
    }

    #[test]
    fn right_drag_keeps_navigation_and_never_clicks() {
        let (_tmp, mut input) = input();
        let origin = PhysicalPosition::new(100.0, 80.0);
        assert!(input.press(right(), "orbit", Some(origin)).is_none());
        let (route, dx, dy) = input
            .motion(origin, PhysicalPosition::new(130.0, 80.0), 1.0)
            .expect("超过阈值应进入拖拽");
        assert_eq!(route.name, "test.drag");
        assert_eq!((dx, dy), (30.0, 0.0));
        assert!(input.release(right().key).is_none());
        assert_eq!(input.click_origin(), None);
    }

    #[test]
    fn click_only_move_past_threshold_cancels_click_even_after_returning() {
        let (_tmp, mut input) = input();
        input.rows.retain(|r| r.spec().trigger != Trigger::Drag);
        let origin = PhysicalPosition::new(100., 80.);
        let away = PhysicalPosition::new(108., 80.);
        input.press(right(), "orbit", Some(origin));
        assert!(!input.dragging());
        assert!(input.motion(origin, away, 2.).is_none());
        assert!(input.dragging());
        assert!(input.motion(away, origin, 2.).is_none());
        assert!(input.release(right().key).is_none());
        assert!(!input.dragging());
    }

    #[test]
    fn cancel_drops_pending_click() {
        let (_tmp, mut input) = input();
        let origin = PhysicalPosition::new(10.0, 20.0);
        input.press(right(), "orbit", Some(origin));
        input.cancel_pointer();
        assert!(input.release(right().key).is_none());
        assert_eq!(input.click_origin(), None);
    }
}
