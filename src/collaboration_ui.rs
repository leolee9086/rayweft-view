//! 只在主线程交换值。窗口授权从不保存到配置；显示审批与提交之间保留请求身份。
use crate::App;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Approval {
    session: u64,
    request: String,
    description: String,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Status {
    enabled: bool,
    attached: bool,
    instance: String,
    short: String,
    document: String,
    error: Option<String>,
    last_edit: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Intent {
    Enable,
    Disable,
    Disconnect,
    Decide {
        session: u64,
        request: String,
        approved: bool,
    },
}

#[derive(Default)]
pub(crate) struct Controls {
    available: bool,
    dirty: bool,
    status: Status,
    approval: Option<Approval>,
    intent: Option<Intent>,
    error: Option<String>,
}

impl Controls {
    pub fn modal(&self) -> bool {
        self.approval.is_some()
    }

    pub fn toolbar(&mut self, ui: &mut egui::Ui) {
        if !self.available {
            return;
        }
        let status = &self.status;
        let button = if status.attached {
            format!("AI 已连接 · {}", status.short)
        } else if status.enabled {
            format!("AI 等待连接 · {}", status.short)
        } else {
            "本机 AI 协作".to_owned()
        };
        ui.menu_button(button, |ui| {
            ui.set_max_width(348.);
            ui.strong("仅允许本机当前登录账户");
            ui.label(if status.document.is_empty() {
                "未打开文档"
            } else {
                &status.document
            });
            ui.weak("开启后，本机同一账户的程序可以查看并编辑此窗口的场景。删除需在这里确认。关闭窗口后授权失效。");
            ui.separator();
            if status.enabled {
                ui.horizontal(|ui| {
                    ui.label(format!("实例 {}", status.short));
                    if ui.button("复制附着参数").clicked() {
                        ui.ctx().copy_text(format!("--mcp-attach {}", status.instance));
                    }
                });
                ui.monospace(&status.instance);
                if status.attached && ui.button("断开当前连接").clicked() {
                    self.intent = Some(Intent::Disconnect);
                    ui.close();
                }
                if ui.button("关闭协作并断开").clicked() {
                    self.intent = Some(Intent::Disable);
                    ui.close();
                }
            } else if ui.button("允许本机 AI 协作").clicked() {
                self.intent = Some(Intent::Enable);
                ui.close();
            }
            if let Some(text) = &status.last_edit {
                ui.separator();
                ui.label(text);
            }
            if let Some(error) = self.error.as_ref().or(status.error.as_ref()) {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
    }

    pub fn confirmation(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.approval else { return };
        let mut approved = false;
        let mut reject = false;
        let modal = egui::Modal::new("collaboration-delete".into()).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 48.).clamp(200., 420.));
            ui.heading("允许本机 AI 删除对象？");
            ui.weak(format!(
                "实例 {} · {}",
                self.status.short, self.status.document
            ));
            ui.label(&prompt.description);
            ui.small(format!("请求：{}", prompt.request));
            ui.separator();
            ui.horizontal(|ui| {
                reject = ui.button("拒绝").clicked();
                approved = ui.button("确认删除").clicked();
            });
        });
        reject |= modal.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if approved || reject {
            // 不交给下一次确认：渲染后还要用原请求号和版本在文档线程重新核对。
            self.intent = Some(Intent::Decide {
                session: prompt.session,
                request: prompt.request.clone(),
                approved: approved && !reject,
            });
        }
    }
}

impl Controls {
    // 即便断开后立即有别的程序附着、复用了同一请求号，也不能复用人的一次点击。
    fn update(&mut self, status: Status, approval: Option<Approval>) -> bool {
        if self.available && self.status == status && self.approval == approval {
            return false;
        }
        if self.approval != approval {
            self.intent = None;
        }
        self.available = true;
        self.status = status;
        self.approval = approval;
        true
    }
}

impl App {
    // about_to_wait 和连接事件共用；不设轮询定时器。只发布文档名，不暴露本机路径。
    pub(super) fn sync_collaboration(&mut self) {
        if self.collaboration_commands.is_none() {
            return;
        }
        let Some(view) = &mut self.view else { return };
        let Some(panel) = &mut view.panel else { return };
        let controls = &mut panel.collaboration;
        let document = self
            .active
            .as_ref()
            .and_then(|m| m.path.file_name())
            .map(|s| s.to_string_lossy());
        let document = document.as_deref();
        let renamed = document.unwrap_or("") != controls.status.document;
        if renamed {
            self.local_mcp.set_document(document);
        }
        let events = self.local_mcp.take_events();
        if controls.available
            && !controls.status.enabled
            && events.is_empty()
            && !renamed
            && !controls.dirty
        {
            return;
        }
        controls.dirty = false;
        for event in events {
            match event {
                crate::local_mcp::Event::Attached { .. } => controls.error = None,
                crate::local_mcp::Event::Detached { .. } => controls.intent = None,
                crate::local_mcp::Event::Error(message) => controls.error = Some(message),
            }
        }
        self.collaboration.observe(self);
        let crate::local_mcp::Status {
            enabled,
            session,
            document,
            instance,
            short,
            last_error,
        } = self.local_mcp.status();
        let approval = self.collaboration.pending().and_then(|p| {
            Some(Approval {
                session: session
                    .filter(|_| enabled && p.session == self.collaboration.current_session())?,
                request: p.request,
                description: format!(
                    "{}\n{} 个分支 · 共 {} 个节点 · 其中隐藏 {} 个",
                    p.description, p.branches, p.nodes, p.hidden
                ),
            })
        });
        let status = Status {
            enabled,
            attached: enabled && session.is_some(),
            instance,
            short,
            document: document.unwrap_or_default(),
            error: last_error,
            last_edit: self.collaboration.last_edit(),
        };
        if let Some(view) = &mut self.view
            && let Some(panel) = &mut view.panel
        {
            let was_modal = panel.collaboration.modal();
            if panel.collaboration.update(status, approval) {
                view.window.request_redraw();
            }
            if panel.collaboration.modal() != was_modal {
                self.windows.refresh("tree");
            }
        }
    }

    pub(super) fn finish_collaboration(&mut self) {
        let Some(intent) = self
            .view
            .as_mut()
            .and_then(|v| v.panel.as_mut())
            .and_then(|p| p.collaboration.intent.take())
        else {
            return;
        };
        let Some(commands) = &self.collaboration_commands else {
            return;
        };
        let result = match intent {
            Intent::Enable => self.local_mcp.enable(commands.clone()),
            Intent::Disable => {
                self.local_mcp.disable();
                Ok(())
            }
            Intent::Disconnect => {
                self.local_mcp.disconnect();
                Ok(())
            }
            Intent::Decide {
                session,
                request,
                approved,
            } => {
                if self.local_mcp.status().session == Some(session) {
                    crate::collaboration::decide(self, &request, approved)
                } else {
                    Err(anyhow::anyhow!("连接已更换，未执行删除"))
                }
            }
        };
        if let Some(view) = &mut self.view
            && let Some(panel) = &mut view.panel
        {
            panel.collaboration.error = result.err().map(|e| format!("{e:#}"));
            panel.collaboration.dirty = true;
            view.window.request_redraw();
        }
        self.sync_collaboration();
    }
}

#[cfg(test)]
#[path = "../tests/unit/collaboration_ui.rs"]
mod tests;

#[cfg(all(test, windows))]
#[path = "../tests/unit/collaboration_window.rs"]
pub(crate) mod fixture;
