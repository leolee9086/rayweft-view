//! 视口、树、属性的入口只决定目标；摆放原点和写入共用同一个选区契约。
//! 文件名与覆盖确认仍由原生对话框处理，坐标不是跨模型的应用偏好。
mod controls;
use super::App;
use anyhow::{Context, Result, ensure};
use bevy_ecs::entity::Entity;
pub(crate) use controls::Controls;
use controls::{Draft, Page};
use rayweft_view::archive::SelectionOrigin;
use serde_json::{Value, json};

pub(crate) enum Target {
    Current,
    Row(Entity),
    /// 固定属性窗使用自己的绑定快照，不能暗改主窗选区。
    Handles(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) document: u64,
    selection: u64,
    tree: u64,
}

pub(crate) struct Selection {
    pub(crate) stamp: Stamp,
    pub(crate) roots: Vec<Entity>,
    pinned: bool,
}

/// 确认后的选择原点属于文档。换选或改树即失效；未确认草稿永不写入这里。
#[derive(bevy_ecs::prelude::Resource)]
struct Placement {
    stamp: Stamp,
    origin: SelectionOrigin,
    point: [f32; 3],
}

impl Selection {
    fn origin(&self, world: &bevy_ecs::world::World) -> SelectionOrigin {
        world
            .get_resource::<Placement>()
            .filter(|p| !self.pinned && p.stamp == self.stamp)
            .map(|p| p.origin)
            .unwrap_or_default()
    }
}

/// 延迟创建的手柄也能投影已提交的枢轴。文档由 World 自身隔离。
pub(crate) fn placement_pivot(w: &bevy_ecs::world::World) -> Option<[f32; 3]> {
    use rayweft_view::hierarchy::Trees;
    w.get_resource::<Placement>()
        .filter(|p| {
            p.stamp.selection == Trees.selection_revision(w) && p.stamp.tree == Trees.revision(w)
        })
        .map(|p| p.point)
}

pub(crate) fn origin_menu(
    ctx: &cordis::Context,
    bus: &std::sync::Arc<cordis_commands::Commands>,
    _: &(),
) -> Result<()> {
    crate::viewport_context::Item {
        group: 30,
        order: 10,
        state: |_, target| target.on_selection(),
        run: |app, target| {
            app.begin_selection_action(target.selection, Page::Edit, target.hit.map(|h| h.point))
        },
    }
    .mount(ctx, bus, "viewport.origin", "编辑摆放原点…")
}

#[cfg(windows)]
pub(crate) fn save_menu(
    ctx: &cordis::Context,
    bus: &std::sync::Arc<cordis_commands::Commands>,
    _: &(),
) -> Result<()> {
    crate::viewport_context::Item {
        group: 20,
        order: 10,
        state: |_, target| target.on_selection(),
        run: |app, target| {
            app.begin_selection_action(target.selection, Page::Save, target.hit.map(|h| h.point))
        },
    }
    .mount(ctx, bus, "viewport.save", "另存选中…")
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

    pub(crate) fn selection_target(&mut self, target: Target, viewport: bool) -> Result<Selection> {
        let model = self.active.as_mut().context("等待文档")?;
        ensure!(!self.loading, "请等待模型载入");
        let w = &mut model._document.world;
        let editor = self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .map(|p| &p.transform);
        crate::transform_panel::ensure_selectable(editor, w)?;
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
            let keep =
                !self.trees.editing_filter(w) && self.trees.selection_covers(w, hit, viewport);
            if !keep {
                self.select_node(hit)?;
            }
        }
        let stamp = self.selection_stamp()?;
        let w = &self.active.as_ref().context("等待文档")?._document.world;
        let roots = self.trees.export_roots(w)?;
        Ok(Selection {
            stamp,
            roots,
            pinned: false,
        })
    }

    pub(crate) fn context_selection(&mut self, entity: Option<Entity>) -> Result<Selection> {
        if let Some(id) = entity {
            self.selection_target(Target::Row(id), true)
        } else {
            Ok(Selection {
                stamp: self.selection_stamp()?,
                roots: Vec::new(),
                pinned: false,
            })
        }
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
        ensure!(!panel.modal(), "请先完成当前对话框");
        let w = &self.active.as_ref().context("等待文档")?._document.world;
        let origin = selection.origin(w);
        panel.selection_save.begin(selection, page, hit, origin);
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
        let origin = change.unwrap_or_else(|| selection.origin(&model._document.world));
        let point = model._document.selection_anchor(&selection.roots, origin)?;
        if change.is_some() {
            model._document.world.insert_resource(Placement {
                stamp: selection.stamp,
                origin,
                point,
            });
            if let Some(view) = &mut self.view {
                if let Some(panel) = &mut view.panel {
                    panel.transform.sync_selection(&model._document.world);
                    panel.transform.set_placement_pivot(point);
                }
                view.window.request_redraw();
            }
            self.windows.refresh("properties");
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

    pub(crate) fn validate_selection(&self, chosen: &Selection) -> Result<()> {
        let stamp = self.selection_stamp()?;
        ensure!(
            stamp.document == chosen.stamp.document
                && stamp.tree == chosen.stamp.tree
                && (chosen.pinned || stamp.selection == chosen.stamp.selection),
            "对象或选区已更改，请取消后重新打开"
        );
        Ok(())
    }

    fn confirm_selection(&mut self, draft: &Draft) -> Result<()> {
        let chosen = &draft.selection;
        self.validate_selection(chosen)?;
        let stamp = chosen.stamp;
        match draft.page {
            Page::Edit => {
                self.selection_origin(stamp.document, Some(draft.origin()))?;
                Ok(())
            }
            #[cfg(windows)]
            Page::Save => self.save_selection_at(stamp.document, &chosen.roots, draft.origin()),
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
