//! 命令页只消费总线快照；没有单独的可执行清单，也不保存业务处理器副本。
use anyhow::{Context as _, Result, ensure};
use cordis_commands::{Commands, Output, Route, Source};
use egui::{ColorImage, ScrollArea, TextEdit, Ui};
use std::sync::Arc;
use tokio::runtime::Handle;

#[derive(Default)]
pub(crate) struct Page {
    routes: Vec<Arc<Route>>,
    filter: String,
    selected: Option<Arc<Route>>,
    arguments: String,
    pending: Option<&'static str>,
    receipt: Option<Reply>,
}

pub(crate) struct Request {
    shown: Arc<Route>,
    arguments: String,
}

pub(crate) struct Reply {
    name: &'static str,
    result: Result<Content>,
}

enum Content {
    Json(String),
    Image(ColorImage),
}

impl Request {
    pub(crate) fn start(
        self,
        runtime: &Handle,
        bus: Arc<Commands>,
        finish: impl FnOnce(Reply) + Send + 'static,
    ) {
        let name = self.shown.name;
        // 处理器异常退出也要解除执行中状态。返回的是命令结果，不是投递成功。
        let work = runtime.spawn(self.execute(bus));
        runtime.spawn(async move {
            let result = work.await.context("命令任务中断").and_then(|r| r);
            finish(Reply { name, result });
        });
    }

    async fn execute(self, bus: Arc<Commands>) -> Result<Content> {
        let args: serde_json::Value =
            serde_json::from_str(&self.arguments).context("参数不是有效的 JSON")?;
        ensure!(args.is_object(), "参数必须是 JSON 对象");
        let output = bus.call_listed(Source::Local, &self.shown, args).await?;
        match output {
            Output::Json(v) => Ok(Content::Json(serde_json::to_string_pretty(&v)?)),
            Output::Png(bytes) => {
                tokio::task::spawn_blocking(move || {
                    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?
                        .into_rgba8();
                    let size = [img.width() as usize, img.height() as usize];
                    Ok(Content::Image(ColorImage::from_rgba_unmultiplied(
                        size,
                        img.as_raw(),
                    )))
                })
                .await?
            }
        }
    }
}

impl Page {
    pub(crate) fn refresh(&mut self, routes: &[Arc<Route>]) {
        self.routes = routes.to_vec();
        if self
            .selected
            .as_ref()
            .is_some_and(|old| !routes.iter().any(|r| Arc::ptr_eq(old, r)))
        {
            self.selected = None;
            self.arguments.clear();
        }
    }

    pub(crate) fn finish(&mut self, reply: Reply) {
        self.pending = None;
        self.receipt = Some(reply);
    }

    pub(crate) fn show(&mut self, ui: &mut Ui) -> Option<Request> {
        let mut request = None;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 64.).max(100.);
            ui.add(
                TextEdit::singleline(&mut self.filter)
                    .hint_text("搜索命令名或说明")
                    .desired_width(width),
            );
            if ui.button("清空").clicked() {
                self.filter.clear();
            }
        });
        let query = self.filter.trim().to_lowercase();
        ScrollArea::vertical()
            .id_salt("command-list")
            .max_height((ui.available_height() * 0.31).max(70.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut found = false;
                for route in &self.routes {
                    if !query.is_empty()
                        && !route.name.to_lowercase().contains(&query)
                        && !route.description.to_lowercase().contains(&query)
                    {
                        continue;
                    }
                    found = true;
                    let active = self
                        .selected
                        .as_ref()
                        .is_some_and(|s| Arc::ptr_eq(s, route));
                    let title = if route.only.is_some() {
                        format!("{} · 仅本机", route.name)
                    } else {
                        route.name.to_string()
                    };
                    if ui
                        .selectable_label(active, title)
                        .on_hover_text(route.description)
                        .clicked()
                        && !active
                    {
                        self.selected = Some(route.clone());
                        self.arguments = "{}".into();
                    }
                }
                if !found {
                    ui.weak("没有匹配的命令");
                }
            });
        ui.separator();
        ScrollArea::vertical()
            .id_salt("command-detail")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(route) = &self.selected {
                    ui.strong(route.name);
                    ui.label(route.description);
                    if let Some(only) = route.only {
                        ui.weak(format!("仅本机：{}", only.reason));
                    } else {
                        ui.weak("GUI 与 MCP 共用");
                    }
                    if route.accepts_json() {
                        ui.push_id(route.name, |ui| {
                            ui.collapsing("参数结构", |ui| {
                                let schema = serde_json::to_string_pretty(&route.schema)
                                    .expect("JSON Schema");
                                if ui.button("复制参数结构").clicked() {
                                    ui.ctx().copy_text(schema.clone());
                                }
                                ui.monospace(schema);
                            });
                            ui.label("参数 · JSON 对象");
                            ui.add(
                                TextEdit::multiline(&mut self.arguments)
                                    .code_editor()
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(3),
                            );
                            if ui
                                .add_enabled(self.pending.is_none(), egui::Button::new("执行命令"))
                                .clicked()
                            {
                                self.pending = Some(route.name);
                                self.receipt = None;
                                request = Some(Request {
                                    shown: route.clone(),
                                    arguments: self.arguments.clone(),
                                });
                            }
                        });
                    }
                } else {
                    ui.weak("请选择命令。没有快捷键的命令也可以在这里执行。");
                }
                if let Some(name) = self.pending {
                    ui.label(format!("正在执行 · {name}"));
                }
                if let Some(reply) = &self.receipt {
                    reply.show(ui);
                }
            });
        request
    }
}

impl Reply {
    fn show(&self, ui: &mut Ui) {
        ui.separator();
        ui.strong(format!("回执 · {}", self.name));
        match &self.result {
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("执行失败：{error:#}"));
            }
            Ok(Content::Json(json)) => {
                if ui.button("复制结果").clicked() {
                    ui.ctx().copy_text(json.clone());
                }
                // 巨大的场景树只预览开头，剪贴板保留完整结果。
                if json.len() > 8192 {
                    ui.weak("仅预览前 8 KiB，复制可取得完整结果。");
                    ui.monospace(&json[..json.floor_char_boundary(8192)]);
                } else {
                    ui.monospace(json);
                }
            }
            Ok(Content::Image(image)) => {
                ui.label(format!("PNG · {} × {}", image.width(), image.height()));
                if ui.button("复制图像").clicked() {
                    ui.ctx().copy_image(image.clone());
                }
            }
        }
    }
}
