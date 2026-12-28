//! 固定窗口只持有这次明确选出的 ECS 引用和本窗输入，不建立第二棵树。
use super::{Editor, SaveRequest};
use anyhow::{Context, Result};
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};
use rayweft_view::{
    hierarchy::Trees,
    scene::Node,
    transforms::{Transforms, modifiers::Modifiers},
};
use std::sync::Arc;

pub(super) enum Source {
    Current(String),
    Checked,
}

impl Editor {
    pub(super) fn pin_buttons(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if let Some(row) = &self.row
                && ui
                    .button("打开绑定副本")
                    .on_hover_text("另开一个始终显示当前实体的属性窗口")
                    .clicked()
            {
                self.pin_request = Some(Source::Current(row.entity.clone()));
            }
            if !self.marked.is_empty()
                && ui
                    .button(format!("绑定所选 {} 项", self.marked.len()))
                    .on_hover_text("新窗口仅绑定所选对象，可逐项编辑或同时变换")
                    .clicked()
            {
                self.pin_request = Some(Source::Checked);
            }
        });
    }

    /// 在发起点击的事件末尾冻结，不等下一帧再取主选。
    pub(crate) fn take_pin(&mut self, w: &mut World) -> Result<Option<Pinned>> {
        let Some(source) = self.pin_request.take() else {
            return Ok(None);
        };
        // 即使从视口直接选取、尚未打开树窗，也从这里开始追踪层级变化。
        Trees.get(w);
        let members = match source {
            Source::Current(handle) => vec![Transforms.resolve(w, &handle)?],
            Source::Checked => Transforms.resolve_selection(w, &self.marked)?,
        };
        let current = members
            .iter()
            .copied()
            .find(|&id| self.showing_entity(Some(id)))
            .or_else(|| members.first().copied())
            .context("没有可绑定的实体")?;
        let mut editor = Editor::default();
        if members.len() > 1 {
            editor.marked.clone_from(&self.marked);
            editor.pivot = self.pivot;
            editor.pivot_mode = self.pivot_mode;
            editor.marked_camera = self.marked_camera;
            editor.invalidate_center();
        }
        editor.focus_entity(Transforms.transform_row(w, current));
        Ok(Some(Pinned {
            world: w.id(),
            members,
            current,
            editor,
            revision: None,
            candidates: None,
        }))
    }
}

pub(crate) struct Pinned {
    world: WorldId,
    members: Vec<Entity>,
    current: Entity,
    revision: Option<u64>,
    candidates: Option<u64>,
    pub(crate) editor: Editor,
}

impl Pinned {
    pub(crate) fn title(&self) -> String {
        let name = self
            .editor
            .row
            .as_ref()
            .and_then(|r| r.name.as_deref())
            .unwrap_or("实体");
        format!(
            "绑定属性 · {name} #{} · {} 项",
            self.current.to_bits(),
            self.members.len()
        )
    }

    /// 只在树变更时清理成员。删除用活动 Node 判定：撤销栈中的占位实体不再可编辑。
    /// 切换文档即旧世界已卸载，即使新世界重用了相同位型也不能接管旧窗口。
    pub(crate) fn sync(
        &mut self,
        w: &World,
        main: &Editor,
        modifiers: &Arc<Modifiers>,
    ) -> Option<bool> {
        if w.id() != self.world {
            return None;
        }
        let revision = Trees.revision(w);
        let topology = self.revision != Some(revision);
        if topology {
            self.revision = Some(revision);
            self.members.retain(|&id| {
                let alive = w.get::<Node>(id).is_some();
                if !alive {
                    self.editor.forget(id);
                }
                alive
            });
            if !self.members.contains(&self.current) {
                self.current = *self.members.first()?;
                self.editor
                    .focus_entity(Transforms.transform_row(w, self.current));
            }
        }
        let editor = &mut self.editor;
        let node = w.get::<Node>(self.current)?;
        let pose = editor
            .row
            .as_ref()
            .is_none_or(|r| r.local_matrix != node.local.to_cols_array());
        let moved = editor
            .row
            .as_ref()
            .is_none_or(|r| r.world_position != node.global.w_axis.truncate().to_array());
        if pose || topology {
            let row = Transforms.transform_row(w, self.current);
            if pose {
                editor.load(row);
            } else {
                // 仅重命名或增删无关对象时，不覆盖本窗尚未应用的数值。
                editor.row = row;
            }
        }
        let details = editor.sync_modifiers(modifiers, w, Some(self.current));
        let marks = editor.current_clip() && self.candidates != Some(main.marks_revision);
        if marks && let Some(clip) = &mut editor.clip {
            self.candidates = Some(main.marks_revision);
            clip.invalidate_marks();
        }
        if topology {
            editor.invalidate_center();
        }
        let center = editor.refresh_center(&Transforms, w);
        Some(topology || pose || moved || details || marks || center)
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        w: &mut World,
        main: &Editor,
        modifiers: &Arc<Modifiers>,
    ) {
        if self.members.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("已绑定 {} 项", self.members.len()));
                let tree = Trees.get(w);
                let name = |id: Entity| format!("{} #{}", tree.nodes[&id].name, id.to_bits());
                let mut selected = self.current;
                egui::ComboBox::from_id_salt("pinned_member")
                    .selected_text(name(selected))
                    .show_ui(ui, |ui| {
                        for &id in &self.members {
                            ui.selectable_value(&mut selected, id, name(id));
                        }
                    });
                if selected != self.current {
                    self.current = selected;
                    self.revision = None;
                    self.editor
                        .focus_entity(Transforms.transform_row(w, selected));
                    self.editor.sync_modifiers(modifiers, w, Some(selected));
                    self.candidates = None;
                    ui.ctx().request_repaint();
                }
            });
        } else {
            ui.weak("已绑定 · 不跟随主选");
        }
        if let Some(clip) = &mut self.editor.clip {
            clip.prepare(&Trees, w, &main.marked);
        }
        // 切换成员不能复用上一个实体的焦点或正在拖动的控件。
        let handles = self
            .members
            .iter()
            .map(|id| id.to_bits().to_string())
            .collect();
        ui.push_id(self.current, |ui| {
            self.editor.show_properties(
                ui,
                Some(main),
                Some(SaveRequest::Handles(handles)),
                |handles| Transforms.selection_center_handles(w, handles),
            );
        });
    }
}
