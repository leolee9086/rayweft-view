//! 视口、树、属性的入口只决定目标；摆放原点和写入共用同一个选区契约。
//! 文件名与覆盖确认仍由原生对话框处理，坐标不是跨模型的应用偏好。
mod controls;
use super::App;
use anyhow::{Context, Result, ensure};
use bevy_ecs::entity::Entity;
pub(crate) use controls::Controls;
use controls::{Draft, Page};
use rayweft_view::{archive::SelectionOrigin, hierarchy::Forest};
use serde_json::{Value, json};

pub(crate) enum Target {
    Current,
    Row(Entity),
    /// 固定属性窗使用自己的绑定快照，不能暗改主窗选区。
    Handles(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    document: u64,
    selection: u64,
    tree: u64,
}

struct Selection {
    stamp: Stamp,
    roots: Vec<Entity>,
    pinned: bool,
}

// 视口命中的是叶网格。若它属于已经选中的组合，右键应保留整个选集；
// 树里点名子行则始终按这一行处理，不把它悄悄提升成祖先。
fn covered(tree: &Forest, selected: &[Entity], mut hit: Entity) -> bool {
    loop {
        if selected.contains(&hit) {
            return true;
        }
        let Some(parent) = tree.nodes.get(&hit).and_then(|n| n.parent) else {
            return false;
        };
        hit = parent;
    }
}

impl App {
    fn selection_stamp(&self) -> Result<Stamp> {
        ensure!(!self.loading, "请等待模型载入");
        let model = self.active.as_ref().context("等待文档")?;
        let w = &model._document.world;
        Ok(Stamp {
            document: model.id,
            selection: self.trees.selection_revision(w),
            tree: self.trees.revision(w),
        })
    }

    fn selection_target(&mut self, target: Target, viewport: bool) -> Result<Selection> {
        let model = self.active.as_mut().context("等待文档")?;
        ensure!(!self.loading, "请等待模型载入");
        let w = &mut model._document.world;
        let panel = self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .context("等待主视口")?;
        panel.transform.ensure_selectable(w)?;
        if let Target::Handles(handles) = target {
            let roots = self.transforms.resolve_selection(w, handles)?;
            ensure!(!roots.is_empty(), "没有绑定的模型");
            return Ok(Selection {
                stamp: self.selection_stamp()?,
                roots,
                pinned: true,
            });
        }
        if let Target::Row(hit) = target {
            let selected: Vec<_> = self.trees.members(w).collect();
            let keep = !self.trees.editing_filter(w)
                && if viewport {
                    covered(self.trees.get(w), &selected, hit)
                } else {
                    selected.contains(&hit)
                };
            if !keep {
                self.select_node(hit)?;
            }
        }
        let stamp = self.selection_stamp()?;
        let w = &self.active.as_ref().context("等待文档")?._document.world;
        ensure!(
            !self.trees.editing_filter(w),
            "请直接选择模型，不要选择裁剪框"
        );
        #[cfg(windows)]
        let roots = self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .context("等待主视口")?
            .transform
            .export_roots(w)?;
        #[cfg(not(windows))]
        let roots: Vec<_> = self.trees.members(w).collect();
        ensure!(!roots.is_empty(), "请先选中模型");
        Ok(Selection {
            stamp,
            roots,
            pinned: false,
        })
    }

    pub(crate) fn open_viewport_context(
        &mut self,
        entity: Entity,
        point: [f32; 3],
        pixel: [f32; 2],
    ) -> Result<()> {
        let selection = self.selection_target(Target::Row(entity), true)?;
        self.begin_selection_action(selection, Page::Menu(pixel), Some(point))
    }

    #[cfg(windows)]
    pub(crate) fn open_selection_save(&mut self, target: Target) -> Result<()> {
        let selection = self.selection_target(target, false)?;
        self.begin_selection_action(selection, Page::Save, None)
    }

    fn begin_selection_action(
        &mut self,
        selection: Selection,
        page: Page,
        hit: Option<[f32; 3]>,
    ) -> Result<()> {
        let view = self.view.as_mut().context("等待视口")?;
        let panel = view.panel.as_mut().context("等待主视口")?;
        ensure!(
            panel.prompt.is_none() && !panel.section.modal() && !panel.selection_save.modal(),
            "请先完成当前对话框"
        );
        panel.selection_save.begin(selection, page, hit);
        view.window.focus_window();
        view.window.request_redraw();
        Ok(())
    }

    /// 只在确认时解算实际几何，不在每个 UI 帧遍历顶点。查询没有编辑副作用。
    pub(crate) fn selection_origin(
        &mut self,
        document: u64,
        change: Option<SelectionOrigin>,
    ) -> Result<Value> {
        ensure!(self.selection_stamp()?.document == document, "文档已切换");
        let selection = self.selection_target(Target::Current, false)?;
        let model = self.active.as_mut().context("等待文档")?;
        let view = self.view.as_mut().context("等待视口")?;
        let panel = view.panel.as_mut().context("等待主视口")?;
        let origin = change.unwrap_or_else(|| panel.selection_save.origin(&selection));
        let point = model._document.selection_anchor(&selection.roots, origin)?;
        if change.is_some() {
            panel.transform.sync_selection(&model._document.world);
            panel.transform.set_placement_pivot(point);
            panel.selection_save.applied = Some((selection.stamp, origin));
            self.windows.refresh("properties");
            view.window.request_redraw();
        }
        let entities: Vec<_> = selection
            .roots
            .iter()
            .map(|id| id.to_bits().to_string())
            .collect();
        Ok(
            json!({"document":document, "entities":entities, "origin":origin, "point":point, "offset":point.map(|x| -x)}),
        )
    }

    fn confirm_selection(&mut self, draft: &Draft) -> Result<()> {
        let stamp = self.selection_stamp()?;
        let chosen = &draft.selection;
        ensure!(
            stamp.document == chosen.stamp.document
                && stamp.tree == chosen.stamp.tree
                && (chosen.pinned || stamp.selection == chosen.stamp.selection),
            "对象或选区已更改，请取消后重新打开"
        );
        match draft.page {
            Page::Edit => {
                self.selection_origin(stamp.document, Some(draft.origin()))?;
                Ok(())
            }
            #[cfg(windows)]
            Page::Save => self.save_selection_at(stamp.document, &chosen.roots, draft.origin()),
            Page::Menu(_) => unreachable!("菜单只切换页面"),
        }
    }

    pub(super) fn finish_selection_action(&mut self) {
        let Some(mut draft) = self
            .view
            .as_mut()
            .and_then(|v| v.panel.as_mut())
            .and_then(|p| p.selection_save.take_confirmed())
        else {
            return;
        };
        if let Err(error) = self.confirm_selection(&draft)
            && let Some(view) = &mut self.view
            && let Some(panel) = &mut view.panel
        {
            draft.error = Some(format!("{error:#}"));
            panel.selection_save.draft = Some(draft);
            view.window.request_redraw();
        }
    }
}
