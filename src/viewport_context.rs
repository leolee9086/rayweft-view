//! 菜单项是 Cordis Commands 的类型化本机端点，不是可远程调用的模拟点击。
//! 仅在命令表变更时建立索引，右键时评估可见性，绘制帧不查询场景或注册表。
//! 根范围空白处的右键单击不弹菜单，改为取消当前选择；对象与组合内仍走菜单。
mod popup;
use crate::App;
use crate::input::{Binding, Trigger, mouse};
use crate::selection_edit::Intent;
use crate::selection_save::Selection;
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::entity::Entity;
use cordis_commands::{Commands, Route};
pub(crate) use popup::Popup;
use std::sync::Arc;
use winit::{dpi::PhysicalSize, event::MouseButton as M};

/// 显式区分真实表面、按层次解析的目标、以及可能覆盖目标的整组选区。
/// 组外及空白处没有表面和选区：导航贡献不能意外作用于上一组选中项。
pub(crate) struct Subject {
    pub selection: Selection,
    pub hit: Option<Hit>,
    pub depth: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Hit {
    pub entity: Entity,
    pub target: Entity,
    pub point: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Hidden,
    Disabled(&'static str),
    Enabled,
}

impl Subject {
    pub fn on_selection(&self) -> State {
        if self.hit.is_some() && !self.selection.roots.is_empty() {
            State::Enabled
        } else {
            State::Hidden
        }
    }
}

/// group 跨插件分组，order 只在组内排序，同序由稳定的路由名打破平局。
/// 执行器取得快照的所有权，后续对话框无需重新拾取或猜测主选。
pub(crate) struct Item {
    pub group: u16,
    pub order: u16,
    pub state: fn(&App, &Subject) -> State,
    pub run: fn(&mut App, Subject) -> Result<()>,
}

impl Item {
    pub fn mount(
        self,
        ctx: &cordis::Context,
        bus: &Arc<Commands>,
        name: &'static str,
        label: &'static str,
    ) -> Result<()> {
        bus.register_local_only(
            ctx,
            name,
            label,
            "主视口右键菜单：需要本次点击和经校验的文档快照",
            self,
        )
    }
}

#[derive(Default)]
pub(crate) struct Contributions(Vec<Arc<Route>>);

fn item(route: &Route) -> &Item {
    route.local::<Item>().expect("只索引右键菜单贡献")
}

impl Contributions {
    pub fn refresh(&mut self, routes: &[Arc<Route>]) {
        self.0.clear();
        self.0.extend(
            routes
                .iter()
                .filter(|r| r.local::<Item>().is_some())
                .cloned(),
        );
        self.0
            .sort_unstable_by_key(|r| (item(r).group, item(r).order, r.name));
    }

    fn resolve(&self, shown: &Arc<Route>) -> Result<&Item> {
        self.0
            .iter()
            .find(|r| Arc::ptr_eq(r, shown))
            .map(|r| item(r))
            .context("此菜单项已卸载或替换，请重新打开菜单")
    }
}

pub(crate) fn edit_menu(ctx: &cordis::Context, bus: &Arc<Commands>, _: &()) -> Result<()> {
    Item {
        group: 40,
        order: 10,
        state: |_, target| {
            if target.on_selection() == State::Enabled && target.selection.roots.len() < 2 {
                State::Disabled("请至少选择两个对象")
            } else {
                target.on_selection()
            }
        },
        run: |app, _| app.begin_selection_edit(Intent::Group("新建组合".into())),
    }
    .mount(ctx, bus, "viewport.group", "用所选对象建组")?;
    Item {
        group: 80,
        order: 10,
        state: |_, target| target.on_selection(),
        run: |app, _| app.clear_viewport_selection(),
    }
    .mount(ctx, bus, "viewport.clear_selection", "取消选择")?;
    Item {
        group: 90,
        order: 10,
        state: |_, target| target.on_selection(),
        run: |app, _| app.begin_selection_edit(Intent::Delete),
    }
    .mount(ctx, bus, "viewport.delete", "删除选中")
}

pub(crate) fn register(
    ctx: &cordis::Context,
    bus: &std::sync::Arc<cordis_commands::Commands>,
) -> Result<()> {
    // 与编辑框的本机按键分开注册；窗口路由先交给 egui 和模态面板。
    Binding::on(
        "删除选中",
        crate::automation::navigation::SCENE,
        Trigger::Press,
        [crate::input::key(winit::keyboard::KeyCode::Delete)],
        |app: &mut App, _| app.begin_selection_edit(Intent::Delete),
    )
    .mount_local_only(ctx, bus, "selection_delete", "删除选中分支，整批可撤销")?;
    Binding::on(
        "用所选对象建组",
        crate::automation::navigation::SCENE,
        Trigger::Press,
        [crate::input::key(winit::keyboard::KeyCode::KeyG).with(crate::input::CTRL)],
        |app: &mut App, _| app.begin_selection_edit(Intent::Group("新建组合".into())),
    )
    .mount_local_only(ctx, bus, "selection_group", "按原树顺序建组并保留世界位置")?;
    #[cfg(windows)]
    crate::scene_clipboard::register(ctx, bus)?;
    Binding::on(
        "视口右键菜单",
        crate::automation::navigation::SCENE,
        Trigger::Click,
        [mouse(M::Right)],
        |app: &mut App, _| {
            // 真实点击用按下点拾取；松开点的少量抖动不改变菜单目标。
            let Some(origin) = app.input.click_origin() else {
                return Ok(());
            };
            app.open_viewport_context_at([origin.x as f32, origin.y as f32])
        },
    )
    .mount_local_only(
        ctx,
        bus,
        "viewport_context",
        "仅真实右键点击；拖拽仍是导航，空白处取消选择，对象菜单与选中由主窗口处理",
    )?;
    Ok(())
}

pub(crate) fn inside(pixel: [f32; 2], size: PhysicalSize<u32>) -> bool {
    pixel[0].is_finite()
        && pixel[1].is_finite()
        && (0.0..size.width as f32).contains(&pixel[0])
        && (0.0..size.height as f32).contains(&pixel[1])
}

/// 主视口右键单击的归属：命中对象或已进入组合时仍由菜单处理；
/// 只有根范围（未进入任何组合）的空白处才把单击当作取消选择。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RightClick {
    Menu,
    Deselect,
}

pub(crate) fn right_click(hit: bool, depth: usize) -> RightClick {
    if hit || depth > 0 {
        RightClick::Menu
    } else {
        RightClick::Deselect
    }
}

impl App {
    /// 按客户区物理像素拾取模型表面，命中后把实体、世界交点和像素交给主窗口；
    /// 根范围空白处没有可显示的菜单，改为取消当前选择。
    pub(crate) fn open_viewport_context_at(&mut self, pixel: [f32; 2]) -> Result<()> {
        let Some(view) = self.view.as_ref().filter(|v| v.panel.is_some()) else {
            return Ok(());
        };
        // 模态对话框或已打开的菜单优先；右键只能作用于真正落在主视口的点击。
        if self.loading || self.active.is_none() || view.panel.as_ref().is_some_and(|p| p.modal()) {
            return Ok(());
        }
        let size = view.window.inner_size();
        if !inside(pixel, size) {
            return Ok(());
        }
        self.selection_scope.interrupt();
        let model = self.active.as_mut().context("等待场景")?;
        let surface = model.pick_surface(&self.picking, size, pixel)?;
        let w = &mut model._document.world;
        // 候选是过滤草稿。右键不能先把候选改选成普通对象，再允许删除或建组。
        if self.trees.editing_filter(w) || self.outliner.model.edit_modal() {
            return Ok(());
        }
        self.trees.sync_scope(w);
        let depth = if self.trees.mode(w) == rayweft_view::hierarchy::SelectionMode::Hierarchical {
            self.trees.scope(w).len()
        } else {
            0
        };
        let hit = surface.and_then(|surface| {
            let raw = surface.geometry;
            Some(Hit {
                entity: raw.entity,
                target: self.trees.scope_target(w, raw.entity)?,
                point: raw.position.to_array(),
            })
        });
        if right_click(hit.is_some(), depth) == RightClick::Deselect {
            // 与左键点空白共用选区清理：不改模式、范围与文档，也不弹菜单。
            self.clear_viewport_selection()?;
            return Ok(());
        }
        let selection = self.context_selection(hit.map(|h| h.target))?;
        let subject = Subject {
            selection,
            hit,
            depth,
        };
        let Some(popup) = Popup::new(self, subject, pixel) else {
            return Ok(());
        };
        let view = self.view.as_mut().context("等待视口")?;
        let panel = view.panel.as_mut().context("等待主视口")?;
        ensure!(!panel.modal(), "请先关闭对话框");
        panel.viewport_menu = Some(popup);
        view.window.request_redraw();
        Ok(())
    }

    /// 等面板归还窗口和文档后才消费路由，执行时菜单本身已经关闭。
    pub(crate) fn finish_viewport_menu(&mut self) {
        let picked = self
            .view
            .as_mut()
            .and_then(|v| v.panel.as_mut())
            .and_then(|p| Popup::take_chosen(&mut p.viewport_menu));
        if let Some((route, subject)) = picked
            && let Err(e) = self.invoke_menu(route, subject)
            && let Some(w) = &self.window
        {
            use crate::window_group::InstanceTitle;
            w.set_instance_title(&format!("菜单操作失败：{e:#}"));
        }
    }

    fn invoke_menu(&mut self, route: Arc<Route>, subject: Subject) -> Result<()> {
        // 不能把旧菜单交给后来同名注册的插件；不跨执行器持有命令表读锁。
        self.refresh_inputs();
        self.validate_selection(&subject.selection)?;
        let entry = self.input.menu.resolve(&route)?;
        ensure!(
            (entry.state)(self, &subject) == State::Enabled,
            "菜单项已不可用，请重新选择"
        );
        (entry.run)(self, subject)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cordis_commands::{Commands, Source};
    use winit::event::MouseButton;

    fn sample(ctx: &cordis::Context, bus: &Arc<Commands>, _: &()) -> Result<()> {
        for (name, group, order) in [
            ("fixture.del", 90, 0),
            ("fixture.svg", 20, 1),
            ("fixture.save", 20, 1),
            ("fixture.nav", 10, 2),
        ] {
            Item {
                group,
                order,
                state: |_, s| s.on_selection(),
                run: |_, _| Ok(()),
            }
            .mount(ctx, bus, name, name)?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn contributions_are_ordered_local_and_cannot_cross_plugin_replacement()
    -> Result<(), cordis::BoxError> {
        let ctx = cordis::Context::new();
        let bus = Arc::new(Commands::default());
        let plugin = || {
            cordis::PreparedPlugin::from_input(
                crate::automation::Provider(sample),
                (bus.clone(), ()),
            )
        };
        let first = ctx.spawn(plugin()).await?;
        let mut menu = Contributions::default();
        menu.refresh(&bus.list(Source::Local));
        assert!(bus.list(Source::Automation).is_empty());
        assert_eq!(
            menu.0.iter().map(|r| r.name).collect::<Vec<_>>(),
            ["fixture.nav", "fixture.save", "fixture.svg", "fixture.del"]
        );
        let shown = menu.0[3].clone();
        assert!(!shown.accepts_json());
        assert!(menu.resolve(&shown).is_ok());
        first.dispose().await?;
        menu.refresh(&bus.list(Source::Local));
        assert!(menu.0.is_empty());
        let second = ctx.spawn(plugin()).await?;
        menu.refresh(&bus.list(Source::Local));
        assert!(menu.resolve(&shown).is_err());
        assert!(menu.resolve(&menu.0[3]).is_ok());
        second.dispose().await?;
        Ok(())
    }

    #[test]
    fn registers_plain_right_click_on_viewport_scene_scope() -> Result<()> {
        let ctx = cordis::Context::new();
        let bus = std::sync::Arc::new(Commands::default());
        register(&ctx, &bus)?;
        let routes = bus.list(Source::Local);
        let route = routes
            .iter()
            .find(|r| r.name == "viewport_context")
            .expect("应注册视口右键点击");
        let binding = route.local::<Binding>().expect("本地绑定");
        assert_eq!(binding.trigger, Trigger::Click);
        assert_eq!(binding.scope, crate::automation::navigation::SCENE);
        assert_eq!(binding.defaults, vec![mouse(MouseButton::Right)]);
        assert_eq!(binding.title, "视口右键菜单");
        assert!(binding.trigger.editable(), "右键仍可在快捷键设置里改绑");
        Ok(())
    }

    #[test]
    fn right_click_deselects_only_root_blank_and_keeps_object_menu() {
        assert_eq!(right_click(false, 0), RightClick::Deselect);
        assert_eq!(right_click(true, 0), RightClick::Menu);
        assert_eq!(right_click(false, 1), RightClick::Menu);
        assert_eq!(right_click(true, 3), RightClick::Menu);
    }

    #[test]
    fn hit_pixel_must_be_finite_and_inside_viewport() {
        let size = PhysicalSize::new(800, 600);
        assert!(inside([0.0, 0.0], size));
        assert!(inside([799.9, 599.9], size));
        assert!(!inside([800.0, 10.0], size));
        assert!(!inside([-1.0, 10.0], size));
        assert!(!inside([f32::NAN, 10.0], size));
    }
}
