//! 窗口和交换链只归事件线程。绑定实体集合、属性草稿与主选状态分离。
use super::{ActiveEventLoop, App, Host, Result, ToolWindow, WindowEvent, WindowId};
use crate::{transform_panel::Pinned, window_group::InstanceTitle};
use cordis_commands::Output;
use std::collections::HashMap;

pub(super) struct CopyWindow {
    win: ToolWindow,
    pin: Pinned,
}

#[derive(Default)]
pub(super) struct Copies {
    pub(super) pending: Option<Pinned>,
    live: HashMap<WindowId, CopyWindow>,
}

impl Host {
    pub(crate) fn invalidate_bound_centers(&mut self) {
        for item in self.copies.live.values_mut() {
            item.pin.editor.invalidate_center();
        }
    }
}

impl App {
    pub(crate) fn sync_copies(&mut self) {
        let copies = &mut self.windows.copies.live;
        if copies.is_empty() {
            return;
        }
        let Some(model) = &self.active else { return };
        let Some(panel) = self.view.as_ref().and_then(|v| v.panel.as_ref()) else {
            return;
        };
        copies.retain(|_, item| {
            let Some(changed) =
                item.pin
                    .sync(&model._document.world, &panel.transform, &self.modifiers)
            else {
                return false;
            };
            if changed {
                item.win.window.set_instance_title(&item.pin.title());
                item.win.window.request_redraw();
            }
            true
        });
    }

    pub(super) fn open_copy(&mut self, el: &ActiveEventLoop) {
        let Some(mut pin) = self.windows.copies.pending.take() else {
            return;
        };
        let (Some(model), Some(v)) = (&self.active, &mut self.view) else {
            return;
        };
        let Some(panel) = &v.panel else { return };
        if pin
            .sync(&model._document.world, &panel.transform, &self.modifiers)
            .is_none()
        {
            return;
        }
        match ToolWindow::new(el, v, &pin.title()) {
            Ok(win) => {
                self.windows
                    .copies
                    .live
                    .insert(win.window.id(), CopyWindow { win, pin });
            }
            Err(e) => {
                if let Some(panel) = &mut v.panel {
                    panel.transform.error = Some(format!("打开绑定副本失败：{e:#}"));
                }
                self.windows.refresh("properties");
            }
        }
    }

    pub(super) fn copy_event(&mut self, id: WindowId, event: WindowEvent) -> Result<()> {
        let copies = &mut self.windows.copies.live;
        if matches!(event, WindowEvent::CloseRequested | WindowEvent::Destroyed) {
            copies.remove(&id);
            return Ok(());
        }
        let Some(item) = copies.get_mut(&id) else {
            return Ok(());
        };
        item.win.event(&event);
        if !matches!(event, WindowEvent::RedrawRequested) {
            return Ok(());
        }
        let (Some(model), Some(view)) = (&mut self.active, &self.view) else {
            return Ok(());
        };
        let Some(panel) = &view.panel else {
            return Ok(());
        };
        let w = &mut model._document.world;
        let pin = &mut item.pin;
        if pin.sync(w, &panel.transform, &self.modifiers).is_none() {
            copies.remove(&id);
            return Ok(());
        }
        let gpu = (
            view.instance.clone(),
            view.device.clone(),
            view.queue.clone(),
        );
        let rendered = item.win.draw(&gpu, |ui| {
            if self.loading {
                ui.disable();
            }
            pin.show(ui, w, &panel.transform, &self.modifiers);
        })?;
        if !rendered {
            return Ok(());
        }
        // 固定面板右键另存只导出本窗冻结的成员，不读取主窗选集，也不改主选。
        if let Some(request) = pin.editor.save_request.take() {
            let target = match request {
                crate::transform_panel::SaveRequest::Row(id) => {
                    crate::selection_save::Target::Row(id)
                }
                crate::transform_panel::SaveRequest::Handles(handles) => {
                    crate::selection_save::Target::Handles(handles)
                }
            };
            let result = self.open_selection_save(target);
            if let Some(item) = self.windows.copies.live.get_mut(&id) {
                item.pin.editor.error = result.err().map(|e| format!("{e:#}"));
                item.win.window.request_redraw();
            }
            if let Some(v) = &self.view {
                v.window.request_redraw();
            }
            return Ok(());
        }
        let Some(action) = pin.editor.pending.take() else {
            return Ok(());
        };
        // 操作与当前绘制同一次事件提交；不切换主选，不借用主窗的 pending。
        let document = model.id;
        let api = self.transforms.clone();
        let result = crate::automation::execute_transform(self, document, &api, action);
        if let Some(item) = self.windows.copies.live.get_mut(&id) {
            let editor = &mut item.pin.editor;
            editor.warning = match &result {
                Ok(Output::Json(data)) => data["warning"].as_str().map(str::to_owned),
                _ => None,
            };
            editor.error = result.err().map(|e| e.to_string());
            item.win.window.request_redraw();
        }
        Ok(())
    }
}
