//! 使用真实的本机插件和 egui 输入帧。只验菜单选择，不启动系统对话框或接管鼠标。
use super::*;
use crate::{automation::VIEWPORT_MENUS, viewport_context::Contributions};
use cordis_commands::{Commands, Source};
use egui::{Event, FullOutput, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

fn find(output: &FullOutput, text: &str) -> Option<Rect> {
    fn locate(shape: &Shape, text: &str) -> Option<Rect> {
        match shape {
            Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
            Shape::Vec(items) => items.iter().find_map(|s| locate(s, text)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|s| locate(&s.shape, text).filter(|r| s.clip_rect.contains(r.center())))
}

fn rect(output: &FullOutput, text: &str) -> Rect {
    find(output, text).unwrap_or_else(|| panic!("未绘制：{text}"))
}

fn click(at: Pos2) -> Vec<Event> {
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    vec![Event::PointerMoved(at), button(true), button(false)]
}

#[test]
fn builtin_items_dispatch_the_painted_route_and_respect_cancellation() -> anyhow::Result<()> {
    let owner = cordis::Context::new();
    let bus = Arc::new(Commands::default());
    for provider in VIEWPORT_MENUS {
        (provider.0)(&owner, &bus, &())?;
    }
    assert!(bus.list(Source::Automation).is_empty());
    let mut menu = Contributions::default();
    menu.refresh(&bus.list(Source::Local));
    let rows: Vec<_> = menu.0.into_iter().map(|r| (r, State::Enabled)).collect();
    let labels = rows.iter().map(|(r, _)| r.name).collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            "viewport.scope.enter",
            "viewport.scope.leave",
            "viewport.scope.root",
            #[cfg(windows)]
            "viewport.save",
            #[cfg(windows)]
            "viewport.svg",
            "viewport.origin",
            "viewport.group",
            "viewport.clear_selection",
            "viewport.delete",
        ]
    );
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(420., 350.));
    let ctx = crate::panel::ui_context();
    // 右下角打开时菜单应完整留在客户区，按实际绘制的位置点，不依赖假定的行高。
    let frame = |events, items: &[(Arc<Route>, State)]| {
        let mut chosen = None;
        let mut cancelled = false;
        let output = crate::ui_frame::run(
            &ctx,
            RawInput {
                screen_rect: Some(screen),
                focused: true,
                events,
                ..Default::default()
            },
            |root| {
                cancelled = show(root.ctx(), [418., 348.], items, &mut chosen);
            },
        );
        (output, chosen, cancelled)
    };
    frame(vec![], &rows);
    let (layout, _, _) = frame(vec![], &rows);
    for (route, _) in &rows {
        let pos = rect(&layout, route.description).center();
        assert!(screen.contains(pos));
        let (_, action, cancelled) = frame(click(pos), &rows);
        assert!(!cancelled);
        assert!(
            action.is_some_and(|chosen| Arc::ptr_eq(&chosen, route)),
            "{}",
            route.name
        );
    }
    let mut disabled = rows.clone();
    let (route, state) = disabled.last_mut().unwrap();
    *state = State::Disabled("忙碌");
    let pos = rect(&layout, route.description).center();
    frame(vec![], &disabled);
    let (_, action, cancelled) = frame(click(pos), &disabled);
    assert!(action.is_none() && !cancelled);
    let (_, action, cancelled) = frame(click(egui::pos2(2., 2.)), &rows);
    assert!(action.is_none() && cancelled);
    Ok(())
}
