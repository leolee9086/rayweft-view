//! 导入意图只在队首解析。连续拖放不会抢占正在解码的文件。
use crate::App;
use anyhow::{Result, ensure};
use serde_json::json;
use std::{collections::VecDeque, path::PathBuf};

#[derive(Clone, Copy, Debug, serde::Deserialize, schemars::JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Open,
    Append,
    Cancel,
}

struct Request {
    ticket: u64,
    path: PathBuf,
    choice: Option<Choice>,
    anchor: Option<crate::placement::Anchor>,
}
#[derive(Default)]
pub struct Queue {
    next: u64,
    items: VecDeque<Request>,
    pub append: bool,
    pub preview: Option<crate::placement::Preview>,
    pub cursor: Option<winit::dpi::PhysicalPosition<f64>>,
    pub ready_at: Option<std::time::Instant>,
    pub failed: Option<String>,
    pub remembered: bool,
}
#[derive(Clone)]
pub struct Prompt {
    pub ticket: u64,
    name: String,
}
impl Prompt {
    pub fn show(&self, ctx: &egui::Context) -> Option<Choice> {
        let mut result = None;
        egui::Modal::new(egui::Id::new(("add-model",self.ticket))).show(ctx,|ui|{
ui.set_width(384.);
ui.heading("场景中已有模型");
ui.add_space(8.);
ui.label(&self.name);
ui.label("打开新文件会替换当前场景。继续编辑会保留现有内容，之后拖入的模型会自动追加到本场景。");
ui.add_space(12.);
ui.horizontal(|ui|{
if ui.button("打开新文件").clicked(){result=Some(Choice::Open);}
if ui.button("继续编辑").clicked(){result=Some(Choice::Append);}
if ui.button("取消").clicked(){result=Some(Choice::Cancel);}
});
});
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return Some(Choice::Cancel);
        }
        result
    }
}
impl Queue {
    fn push(
        &mut self,
        path: PathBuf,
        explicit_open: bool,
        anchor: Option<crate::placement::Anchor>,
    ) {
        self.next += 1;
        self.items.push_back(Request {
            ticket: self.next,
            path,
            anchor,
            choice: explicit_open.then_some(Choice::Open),
        });
    }
    fn prompt(&self) -> Option<Prompt> {
        let r = self.items.front()?;
        (r.choice.is_none() && !self.remembered).then(|| Prompt {
            ticket: r.ticket,
            name: r
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        })
    }
    fn resolve(&mut self, ticket: u64, choice: Choice) -> Result<()> {
        ensure!(
            self.prompt().is_some_and(|p| p.ticket == ticket),
            "这次导入选择已失效"
        );
        if choice == Choice::Cancel {
            self.items.pop_front();
        } else {
            self.items.front_mut().unwrap().choice = Some(choice);
        }
        Ok(())
    }
    fn take(&mut self, document: Option<u64>) -> Option<PathBuf> {
        let active = document.is_some();
        let r = self.items.front()?;
        let choice = r.choice.or_else(|| {
            if !active {
                Some(Choice::Open)
            } else {
                self.remembered.then_some(Choice::Append)
            }
        })?;
        self.append = choice == Choice::Append;
        if self.append {
            self.remembered = true;
        }
        let request = self.items.pop_front()?;
        // 打开新文档使旧世界的落点失效。未提供落点的自动导入沿用文件原坐标。
        self.preview = request
            .anchor
            .filter(|a| self.append && Some(a.document) == document)
            .map(|a| crate::placement::Preview::new(request.ticket, a));
        self.ready_at = None;
        self.cursor = None;
        Some(request.path)
    }
}
impl App {
    pub fn enqueue(&mut self, path: PathBuf, explicit_open: bool) {
        self.enqueue_at(path, explicit_open, None);
    }
    pub fn enqueue_at(
        &mut self,
        path: PathBuf,
        explicit_open: bool,
        anchor: Option<crate::placement::Anchor>,
    ) {
        self.imports.push(path, explicit_open, anchor);
        self.advance_imports();
    }
    pub fn decide(&mut self, ticket: u64, choice: Choice) -> Result<()> {
        ensure!(
            self.prompt().is_some_and(|p| p.ticket == ticket),
            "导入选择已过期"
        );
        self.imports.resolve(ticket, choice)?;
        self.advance_imports();
        Ok(())
    }
    fn prompt(&self) -> Option<Prompt> {
        if self.loading || self.remaining != 0 || self.pending.is_some() || self.active.is_none() {
            return None;
        }
        self.imports.prompt()
    }
    pub fn import_state(&self) -> serde_json::Value {
        let m = self.active.as_ref();
        json!({"placement":self.imports.preview.map(|p|p.state()),"queued":self.imports.items.len(),"prompt":self.prompt().map(|p|json!({"ticket":p.ticket,"name":p.name})),"remembered":self.imports.remembered,"failure":self.imports.failed,"generation":m.map(|m|m.render),"files":m.map_or(0,|m|m.files),"triangles":m.map_or(0,|m|m.triangles),"textures_pending":self.remaining})
    }
    pub fn advance_imports(&mut self) {
        if self.loading || self.remaining != 0 || self.pending.is_some() {
            return;
        }
        if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut())
            && let Some((ticket, choice)) = panel.decision.take()
        {
            if let Err(e) = self.imports.resolve(ticket, choice) {
                eprintln!("{e}");
            }
        }
        let busy = self.view.as_ref().is_some_and(|v| v.shot.is_some())
            || self.active.as_ref().is_some_and(|m| {
                m._document
                    .world
                    .contains_resource::<rayweft_view::gizmos::Gesture>()
            });
        let prompt = if busy { None } else { self.prompt() };
        // 快速连拖时首个模型可能刚被安装，主窗口尚未来得及构建交互层。
        if !self.imports.items.is_empty() && self.active.is_some()
            && let Some(view) = &mut self.view && view.panel.is_none()
        {
            view.toggle_panel(true);
            if let Some(panel) = &mut view.panel {
                panel.open = false;
            }
        }
        if let Some(v) = self.view.as_mut()
            && let Some(panel) = v.panel.as_mut()
            && panel.prompt.as_ref().map(|p| p.ticket) != prompt.as_ref().map(|p| p.ticket)
        {
            panel.prompt = prompt;
            self.pointer = Default::default();
            v.window.request_redraw();
        }
        if !busy && let Some(path) = self.imports.take(self.active.as_ref().map(|m| m.id)) {
            self.start_import(path);
        }
    }
}
