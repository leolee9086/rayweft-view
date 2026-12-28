//! 主视口右键只处理真实点击：按下到松开未超过拖拽阈值才走到这里，
//! 超过阈值仍由导航的拖拽绑定处理。命中只认模型表面，空白和图标不弹菜单。
use crate::App;
use crate::input::{Binding, Trigger, mouse};
use anyhow::{Context as _, Result};
use winit::{dpi::PhysicalSize, event::MouseButton as M};

pub(crate) fn register(
    ctx: &cordis::Context,
    bus: &std::sync::Arc<cordis_commands::Commands>,
) -> Result<()> {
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
        "仅真实右键点击；拖拽仍是导航，菜单与选中由主窗口处理",
    )?;
    Ok(())
}

fn inside(pixel: [f32; 2], size: PhysicalSize<u32>) -> bool {
    pixel[0].is_finite()
        && pixel[1].is_finite()
        && (0.0..size.width as f32).contains(&pixel[0])
        && (0.0..size.height as f32).contains(&pixel[1])
}

impl App {
    /// 按客户区物理像素拾取模型表面，命中后把实体、世界交点和像素交给主窗口。
    pub(crate) fn open_viewport_context_at(&mut self, pixel: [f32; 2]) -> Result<()> {
        let Some(view) = self.view.as_ref().filter(|v| v.panel.is_some()) else {
            return Ok(());
        };
        if self.loading || self.active.is_none() {
            return Ok(());
        }
        let size = view.window.inner_size();
        if !inside(pixel, size) {
            return Ok(());
        }
        let Some(surface) =
            self.active
                .as_mut()
                .context("等待场景")?
                .pick_surface(&self.picking, size, pixel)?
        else {
            return Ok(());
        };
        let hit = surface.geometry;
        self.open_viewport_context(hit.entity, hit.position.to_array(), pixel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cordis_commands::{Commands, Source};
    use winit::event::MouseButton;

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
        Ok(())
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
