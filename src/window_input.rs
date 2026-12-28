use crate::input::{Binding, Gesture, Pulse};
use crate::{
    App,
    automation::{inspector, model_files},
    transform_panel,
};
use anyhow::Result;
use cordis_commands::Route;
use winit::event::WindowEvent;
impl App {
    pub(crate) fn dispatch(&mut self, route: &Route, pulse: Pulse) -> Result<()> {
        route
            .local::<Binding>()
            .expect("只分发带绑定的路由")
            .execute(self, pulse)?;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
        Ok(())
    }
    pub(crate) fn reset_input(&mut self) {
        self.input.clear();
        self.clock.tick(false);
        self.pointer = Default::default();
        self.selection_scope.interrupt();
        if let Some(preview) = &mut self.imports.preview {
            preview.dragging = false;
        }
        if let Some(p) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
            p.transform.cancel_drag();
            p.section.cancel_brush();
            p.material.bucket = false;
            p.material.hint.clear();
            p.boost = false;
        }
    }
    fn input_mode(&self) -> &'static str {
        if self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .is_some_and(|p| p.material.picking && p.material.open)
        {
            inspector::mode(&self.input)
        } else {
            self.navigation.mode.id()
        }
    }
    pub(crate) fn refresh_inputs(&mut self) {
        if self.input.sync() {
            self.reset_input();
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }
    pub(crate) fn route_input(&mut self, e: &WindowEvent) -> Result<bool> {
        self.refresh_inputs();
        let doc = self.active.as_ref().map(|m| m.id);
        if doc != self.input.document {
            self.reset_input();
            self.input.document = doc;
        }
        if matches!(e, WindowEvent::Focused(false)) {
            self.reset_input();
        }
        if matches!(e, WindowEvent::CursorLeft { .. }) {
            self.pointer.last = None;
            self.selection_scope.interrupt();
            self.input.cancel_pointer();
        }
        let signal = self.input.signal(e);
        if signal.is_some_and(|s| s.down) && !matches!(e, WindowEvent::MouseInput { .. }) {
            self.selection_scope.interrupt();
        }
        let panel = self.view.as_ref().and_then(|v| v.panel.as_ref());
        let prompt = panel.is_some_and(|p| p.prompt.is_some());
        let modal = panel.is_some_and(|p| p.modal());
        let material = panel.is_some_and(|p| p.material.picking && p.material.open);
        let mode = self.input_mode();
        if modal {
            self.input.interrupt();
            if prompt && let Some(r) = self.input.local(model_files::PROMPT, signal) {
                self.dispatch(&r, Pulse::Press(1.))?;
            }
        } else {
            self.input.context(mode);
        }
        // 释放始终先交还原捕获者，即使焦点、鼠标位置或修饰键已经改变。
        let released = signal
            .filter(|s| !s.down)
            .and_then(|s| self.input.release(s.chord.key));
        if !modal && !material {
            let pin = self.input.gesture(model_files::PIN, None, signal);
            if self.placement_event(e, pin) {
                if pin == Gesture::Start {
                    self.input.capture(model_files::PIN, signal);
                }
                return Ok(true);
            }
        }
        let handle =
            self.input
                .gesture(transform_panel::HANDLE, Some(transform_panel::GRAB), signal);
        let mut consumed = false;
        if let Some(v) = &mut self.view
            && let Some(p) = &mut v.panel
        {
            consumed = p.event(&v.window, e, handle);
            if p.transform.grabbing() && handle == Gesture::Start {
                self.input.capture(transform_panel::HANDLE, signal);
            }
            if !p.transform.grabbing() {
                self.input.forget(transform_panel::HANDLE);
            }
        }
        if matches!(e, WindowEvent::RedrawRequested) {
            if modal && !prompt {
                return Ok(false);
            }
            self.material_controls();
            self.navigation_tick()?;
            return Ok(false);
        }
        if !matches!(
            e,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::CursorMoved { .. }
        ) {
            return Ok(false);
        }
        if consumed || modal {
            if signal.is_some() {
                self.selection_scope.interrupt();
            }
            if let WindowEvent::CursorMoved { position, .. } = e {
                self.input.cancel_pointer();
                // 模态弹层关闭后的下一次点击可能不会再发 CursorMoved；
                // 保留当前位置，右键才不会退回旧点或因为缺少位置而丢失目标。
                self.pointer.last = modal.then_some(*position);
            }
            return Ok(true);
        }
        if self.section_brush(e)? {
            return Ok(true);
        }
        if let WindowEvent::CursorMoved { position, .. } = e {
            if let Some(last) = self.pointer.last.replace(*position)
                && let Some(v) = &self.view
            {
                let drag = self.input.motion(last, *position, v.window.scale_factor());
                if self.input.dragging() {
                    self.selection_scope.interrupt();
                }
                if let Some((r, x, y)) = drag {
                    self.dispatch(&r, Pulse::Drag(x, y))?;
                }
            }
        } else if let Some(s) = signal {
            let fire = if s.down {
                self.input.press(s.chord, mode, self.pointer.last)
            } else {
                released
            };
            if let Some(r) = fire {
                self.dispatch(&r, Pulse::Press(s.amount))?;
            }
            self.input.context(self.input_mode());
            self.material_controls();
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        Ok(true)
    }
}
