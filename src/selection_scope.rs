//! 应用层：选择命令和窗口手势都提交到文档；设置不依赖面板的创建和绘制。
//! 精确定位、取材质、原始挂点不走交互拾取。
mod settings;
pub(crate) use settings::{Preferences, Setting};
mod commands;
pub(crate) use commands::{navigation_menu, register};

use crate::{App, selection_ui::Request, surface_pick::NodeHit};
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::{entity::Entity, world::World};
use rayweft_view::hierarchy::{Marks, SelectionMode, Trees};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Aim {
    Object(Entity),
    Outside,
    Blank,
}

struct Click {
    at: Instant,
    pixel: [f32; 2],
    aim: Aim,
    // 首次选择本身会改变版本，必须记提交后的值。树窗定位、改挂、换文档均打断双击。
    stamp: (u64, u64, u64),
}

impl Click {
    fn pairs(&self, next: &Click, scale: f32) -> bool {
        self.aim == next.aim
            && self.stamp == next.stamp
            && next.at.saturating_duration_since(self.at) <= Duration::from_millis(450)
            && (self.pixel[0] - next.pixel[0]).hypot(self.pixel[1] - next.pixel[1]) <= 4. * scale
    }
}

#[derive(Default)]
pub(crate) struct Controller {
    click: Option<Click>,
    settings: settings::Settings,
}

impl Controller {
    pub(crate) fn interrupt(&mut self) {
        self.click = None;
    }

    /// 仅新文档使用应用默认值，追加模型不重置当前文档的选择。
    pub(crate) fn activate(&mut self, trees: &Trees, w: &mut World) {
        self.interrupt();
        trees.set_mode(w, self.settings.default_mode());
    }

    pub(crate) fn options(&self) -> Preferences {
        self.settings.options()
    }

    /// 提交范围编辑，不依赖视口或面板。模式确认后才更新下次打开的默认值。
    fn apply(&mut self, trees: &Trees, w: &mut World, edit: Edit) -> Result<bool> {
        trees.sync_scope(w);
        let before = trees.selection_revision(w);
        match edit {
            Edit::Mode(mode) => {
                trees.set_mode(w, mode);
                self.settings.remember(trees.mode(w));
            }
            Edit::Enter(id) => {
                trees.enter(w, id)?;
            }
            Edit::Leave(depth) => {
                let depth = depth.unwrap_or_else(|| trees.scope(w).len().saturating_sub(1));
                trees.leave(w, depth)?;
            }
            Edit::Toggle(id) => trees.mark(w, Marks::Toggle(id))?,
            Edit::Clear => trees.clear_selection(w),
        }
        Ok(trees.selection_revision(w) != before)
    }
}

enum Edit {
    Mode(SelectionMode),
    Enter(Entity),
    Leave(Option<usize>),
    Toggle(Entity),
    Clear,
}

impl App {
    /// 只下发已提交的快照；路径名称仅在文档、结构或范围改变时重建。
    pub(crate) fn sync_selection_scope(&mut self) {
        let active = self.active.as_mut().map(|model| {
            let w = &mut model._document.world;
            self.trees.sync_scope(w);
            (model.id, w)
        });
        let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) else {
            return;
        };
        let projection = &mut panel.selection_ui.projection;
        projection.options = self.selection_scope.options();
        projection.error = self.selection_scope.settings.error().cloned();
        let Some((document, w)) = active else {
            projection.mode = self.selection_scope.settings.default_mode();
            projection.path.clear();
            projection.stamp = None;
            return;
        };
        let mode = self.trees.mode(w);
        let path = self.trees.scope(w);
        let stamp = (document, self.trees.revision(w), mode, path.last().copied());
        if projection.stamp == Some(stamp) {
            return;
        }
        projection.stamp = Some(stamp);
        projection.mode = mode;
        projection.path = if mode == SelectionMode::Hierarchical && !path.is_empty() {
            let ids = path.to_vec();
            let tree = self.trees.get(w);
            ids.iter()
                .filter_map(|id| tree.nodes.get(id).map(|node| node.name.clone()))
                .collect()
        } else {
            Vec::new()
        };
    }

    pub(crate) fn finish_scope_request(&mut self) {
        let Some(request) = self
            .view
            .as_mut()
            .and_then(|v| v.panel.as_mut())
            .and_then(|p| p.selection_ui.take_request())
        else {
            return;
        };
        let edit = match request {
            Request::Setting(change) => return self.change_selection_setting(change),
            Request::Mode(m) if self.active.is_none() => {
                self.selection_scope.settings.remember(m);
                self.sync_selection_scope();
                return;
            }
            Request::Mode(m) => Edit::Mode(m),
            Request::Leave(depth) => Edit::Leave(Some(depth)),
        };
        if let Err(e) = self.scope_edit(edit)
            && let Some(w) = &self.window
        {
            use crate::window_group::InstanceTitle;
            w.set_instance_title(&format!("切换选择范围失败：{e:#}"));
        }
    }

    fn change_selection_setting(&mut self, change: Setting) {
        self.selection_scope.settings.change(change);
        self.sync_selection_scope();
        if let Some(view) = &self.view {
            view.window.request_redraw();
        }
    }

    fn scope_edit(&mut self, edit: Edit) -> Result<bool> {
        self.selection_scope.interrupt();
        ensure!(!self.loading, "等待场景就绪");
        let model = self.active.as_mut().context("等待文档")?;
        let w = &mut model._document.world;
        let view = self.view.as_mut();
        let panel = view.as_ref().and_then(|v| v.panel.as_ref());
        crate::transform_panel::ensure_selectable(panel.map(|p| &p.transform), w)?;
        if !self.selection_scope.apply(&self.trees, w, edit)? {
            return Ok(false);
        }
        if let Some(id) = self.trees.selected(w) {
            self.outliner.model.reveal(self.trees.get(w), id);
        } else {
            self.outliner.model.selected = None;
        }
        if let Some(view) = view {
            if let Some(panel) = &mut view.panel {
                panel.transform.sync_selection(w);
            }
            view.window.request_redraw();
        }
        self.windows.refresh("tree");
        self.windows.refresh("properties");
        self.sync_selection_scope();
        Ok(true)
    }

    pub(crate) fn selection_click(&mut self, toggle: bool) -> Result<()> {
        let Some(pos) = self.input.click_origin().or(self.pointer.last) else {
            return Ok(());
        };
        if self.active.is_some() && !self.loading {
            self.interactive_pick([pos.x as f32, pos.y as f32], toggle, None)?;
        }
        Ok(())
    }

    /// 右击空白与对象菜单的“取消选择”共用左键点空白的清理路径，
    /// 不改选择模式、已进入的组合范围或文档；没有选区时不触碰文档。
    pub(crate) fn clear_viewport_selection(&mut self) -> Result<()> {
        let Some(model) = self.active.as_ref() else {
            return Ok(());
        };
        let w = &model._document.world;
        if self.trees.selected(w).is_none() && self.trees.members(w).next().is_none() {
            return Ok(());
        }
        self.scope_edit(Edit::Clear)?;
        Ok(())
    }

    /// 本地点击用真实时间配对；结构化自动化显式指定单击/双击，不混入下一次人手操作。
    fn interactive_pick(
        &mut self,
        pixel: [f32; 2],
        toggle: bool,
        explicit: Option<bool>,
    ) -> Result<Option<Entity>> {
        let view = self.view.as_ref().context("等待视口")?;
        ensure!(
            crate::viewport_context::inside(pixel, view.window.inner_size()),
            "像素超出视口"
        );
        let scale = view.window.scale_factor() as f32;
        let outside_exit = self.selection_scope.options().outside_exit;
        let document = self.active.as_ref().context("等待文档")?.id;
        let previous = self.selection_scope.click.take();
        let hit = self.pick_node(document, pixel, false, true)?;
        let w = &mut self.active.as_mut().context("等待文档")?._document.world;
        self.trees.sync_scope(w);
        let aim = match hit {
            Some((NodeHit::Marker(id), _)) => {
                self.select_node(id)?;
                return Ok(Some(id));
            }
            Some((NodeHit::Surface(surface), _)) => self
                .trees
                .scope_target(w, surface.geometry.entity)
                .map_or(Aim::Outside, Aim::Object),
            None => Aim::Blank,
        };
        let hierarchical = self.trees.mode(w) == SelectionMode::Hierarchical;
        let below_root = hierarchical && !self.trees.scope(w).is_empty();
        let mut next = Click {
            at: Instant::now(),
            pixel,
            aim,
            stamp: (
                document,
                self.trees.revision(w),
                self.trees.selection_revision(w),
            ),
        };
        let double = !toggle
            && hierarchical
            && explicit.unwrap_or_else(|| previous.is_some_and(|old| old.pairs(&next, scale)));
        let target = match aim {
            Aim::Object(id) => {
                if toggle {
                    self.scope_edit(Edit::Toggle(id))?;
                } else if !double || !self.scope_edit(Edit::Enter(id))? {
                    self.select_node(id)?;
                }
                Some(id)
            }
            Aim::Outside | Aim::Blank => {
                if !toggle {
                    if double && outside_exit && below_root {
                        self.scope_edit(Edit::Leave(None))?;
                    } else {
                        self.scope_edit(Edit::Clear)?;
                    }
                }
                None
            }
        };
        if hierarchical && !double && !toggle && explicit.is_none() {
            next.stamp.2 = Trees
                .selection_revision(&self.active.as_ref().context("等待文档")?._document.world);
            self.selection_scope.click = Some(next);
        }
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn double_requires_same_target_stamp_distance_and_time() {
        let mut a = Click {
            at: Instant::now(),
            pixel: [80., 44.],
            aim: Aim::Blank,
            stamp: (1, 2, 3),
        };
        let mut b = Click {
            at: a.at + Duration::from_millis(200),
            pixel: [85., 44.],
            ..a
        };
        assert!(a.pairs(&b, 2.));
        assert!(!a.pairs(&b, 1.));
        b.aim = Aim::Outside;
        assert!(!a.pairs(&b, 2.));
        a.aim = Aim::Outside;
        b.stamp.2 += 1;
        assert!(!a.pairs(&b, 2.));
        b.stamp = a.stamp;
        b.at += Duration::from_secs(1);
        assert!(!a.pairs(&b, 2.));
    }

    #[test]
    fn clear_keeps_mode_and_entered_scope() -> anyhow::Result<()> {
        use glam::Mat4;
        use rayweft_view::scene::Node;
        let mut w = World::new();
        let node = |parent| Node {
            source_index: 0,
            parent,
            local: Mat4::IDENTITY,
            global: Mat4::IDENTITY,
        };
        let group = w.spawn(node(None)).id();
        let a = w.spawn(node(Some(group))).id();
        let b = w.spawn(node(Some(group))).id();
        Trees.set_mode(&mut w, SelectionMode::Hierarchical);
        Trees.enter(&mut w, group)?;
        Trees.select(&mut w, a)?;
        Trees.mark(&mut w, Marks::Toggle(b))?;
        assert_eq!(Trees.members(&w).count(), 2);
        let mut controller = Controller::default();
        assert!(controller.apply(&Trees, &mut w, Edit::Clear)?);
        assert!(Trees.selected(&w).is_none());
        assert_eq!(Trees.members(&w).count(), 0);
        assert_eq!(Trees.mode(&w), SelectionMode::Hierarchical);
        assert_eq!(Trees.scope(&w).len(), 1);
        assert_eq!(Trees.scope(&w)[0], group);
        assert!(!controller.apply(&Trees, &mut w, Edit::Clear)?);
        Ok(())
    }
}
