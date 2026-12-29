//! 两个窗口共用结构动作。只在发起时读取一次真实选集；弹窗跨帧只保留冻结的操作。
use crate::{
    App,
    outliner::Outline,
    transform_panel::{Action, Editor, ensure_selectable},
};
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::world::World;
use rayweft_view::{
    hierarchy::Trees,
    transforms::{Transforms, organize},
};

pub(crate) enum Intent {
    Delete,
    DeleteClip,
    Group(String),
}

#[derive(Default)]
pub(crate) struct Controls {
    prompt: Option<Prompt>,
    ready: Option<Action>,
}

enum Prompt {
    Delete {
        selected: usize,
        hidden: usize,
        clip: bool,
        plan: rayweft_view::transforms::Deletion,
    },
    Wrap {
        changes: Vec<rayweft_view::display_impact::Impact>,
        selected: usize,
        op: rayweft_view::transforms::operation::Operation,
    },
    Error(String),
}

impl Controls {
    pub fn modal(&self) -> bool {
        self.prompt.is_some()
    }

    /// 确认框未决或已有待派发动作时，协作写入不得插队。
    pub fn busy(&self) -> bool {
        self.modal() || self.ready.is_some()
    }

    pub fn take(&mut self) -> Option<Action> {
        self.ready.take()
    }

    pub fn begin(
        &mut self,
        w: &mut World,
        editor: Option<&Editor>,
        tree: &mut Outline,
        intent: Intent,
    ) -> Result<()> {
        ensure!(!self.modal() && self.ready.is_none(), "请先完成当前操作");
        ensure_selectable(editor, w)?;
        let clip = matches!(intent, Intent::DeleteClip);
        // 只有写明“删除此框”的按钮可以在候选编辑中发起操作，Delete 不作猜测。
        ensure!(
            Trees.editing_filter(w) == clip,
            "编辑裁剪候选时请使用“删除此框”或先改选模型"
        );
        let ids: Vec<_> = if clip {
            vec![Trees.selected(w).context("裁剪框已移除")?]
        } else {
            Trees.members(w).collect()
        };
        if ids.is_empty() {
            return Ok(());
        }
        let selected = ids.len();
        self.prompt = Some(match intent {
            Intent::Delete | Intent::DeleteClip => {
                let plan = Transforms.prepare_deletion(w, &ids)?;
                let hidden = tree.hidden_count(w, plan.affected());
                Prompt::Delete {
                    selected,
                    hidden,
                    clip,
                    plan,
                }
            }
            Intent::Group(name) => {
                ensure!(selected >= 2, "请至少选择两个对象再建组");
                let op = organize::group(w, &ids, &name);
                let roots = Transforms.branch_roots(w, &ids)?;
                let parent = organize::group_parent(w, &roots)?;
                Trees.get(w);
                let forest = w.resource::<rayweft_view::hierarchy::Forest>();
                let changes = rayweft_view::display_impact::changes(w, forest, &roots, parent);
                if roots.len() > 1 && changes.is_empty() {
                    self.ready = Some(Action::Operation(op));
                    return Ok(());
                }
                Prompt::Wrap {
                    selected,
                    op,
                    changes,
                }
            }
        });
        Ok(())
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.prompt else { return };
        let mut confirm = false;
        let mut cancel = false;
        let modal = egui::Modal::new("selection-edit".into()).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 48.).clamp(200., 380.));
            let accept = match prompt {
                Prompt::Delete {
                    selected,
                    hidden,
                    clip,
                    plan,
                } => {
                    ui.heading(if *clip {
                        "删除此裁剪框？"
                    } else {
                        "删除选中对象？"
                    });
                    ui.label(format!(
                        "选中 {selected} 项，删除 {} 个分支，共 {} 个节点。",
                        plan.roots().len(),
                        plan.affected().len()
                    ));
                    if *hidden != 0 {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            format!("其中 {hidden} 个节点因折叠或搜索未显示。"),
                        );
                    }
                    ui.weak(if *clip {
                        "包括框的子项，不按过滤候选删除。"
                    } else {
                        "包括所有子项，可一次撤销。"
                    });
                    Some("确认删除")
                }
                Prompt::Wrap { selected, changes, .. } => {
                    if changes.is_empty() {
                        ui.heading("在外面再包一层组合？");
                        ui.label(format!(
                            "选中的 {selected} 项属于同一条已选分支。子项将留在原位，不会被重复移动。"
                        ));
                    } else {
                        ui.heading("建组会改变继承显示");
                        egui::ScrollArea::vertical().max_height(200.).show(ui, |ui| {
                            for state in changes { ui.label(state.summary()); }
                        });
                    }
                    Some("确认建组")
                }
                Prompt::Error(message) => {
                    ui.heading("未执行操作");
                    ui.label(message);
                    None
                }
            };
            ui.separator();
            ui.horizontal(|ui| {
                cancel = ui
                    .button(if accept.is_some() { "取消" } else { "关闭" })
                    .clicked();
                if let Some(label) = accept {
                    confirm = ui.button(label).clicked();
                }
            });
        });
        if cancel || modal.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.prompt = None;
        } else if confirm {
            self.ready = match self.prompt.take().expect("确认框仍在") {
                Prompt::Delete { plan, .. } => Some(Action::DeleteSelection(plan)),
                Prompt::Wrap { op, .. } => Some(Action::Operation(op)),
                Prompt::Error(_) => None,
            };
        } else {
            return;
        }
        ctx.request_repaint();
    }
}

impl App {
    pub(crate) fn begin_selection_edit(&mut self, intent: Intent) -> Result<()> {
        ensure!(!self.loading, "请等待模型载入");
        let model = self.active.as_mut().context("等待文档")?;
        let view = self.view.as_mut().context("等待视口")?;
        let panel = view.panel.as_mut().context("等待主视口")?;
        ensure!(
            !panel.modal() && !self.outliner.model.dialog_open(),
            "请先关闭对话框"
        );
        let w = &mut model._document.world;
        if Trees.selected(w).is_none() || Trees.editing_filter(w) {
            return Ok(());
        }
        if let Err(e) =
            panel
                .selection_edit
                .begin(w, Some(&panel.transform), &mut self.outliner.model, intent)
        {
            panel.selection_edit.prompt = Some(Prompt::Error(format!("{e:#}")));
        }
        if panel.selection_edit.modal() {
            self.windows.refresh("tree");
        }
        view.window.request_redraw();
        // 普通建组无弹窗，在同一事件内消费请求，不把动作留给下一份文档。
        self.finish_selection_edit();
        Ok(())
    }

    pub(super) fn finish_selection_edit(&mut self) {
        let Some(action) = self
            .view
            .as_mut()
            .and_then(|v| v.panel.as_mut())
            .and_then(|p| p.selection_edit.take())
        else {
            return;
        };
        let Some(document) = self.active.as_ref().map(|m| m.id) else {
            return;
        };
        let api = self.transforms.clone();
        if let Err(e) = crate::automation::execute_transform(self, document, &api, action)
            && let Some(view) = &mut self.view
            && let Some(panel) = &mut view.panel
        {
            panel.selection_edit.prompt = Some(Prompt::Error(format!("{e:#}")));
            view.window.request_redraw();
        }
    }
}
