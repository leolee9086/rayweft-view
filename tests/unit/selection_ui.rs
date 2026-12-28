//! 无窗口绘制。仅验证 UI 产生正确意图，不能自行改变投影或保存设置。
use super::*;
use crate::panel::ui_context;
use egui::{Context, Event, FullOutput, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

const WIDE: [f32; 2] = [1000.0, 600.0];
const NARROW: [f32; 2] = [300.0, 400.0];

fn frame(ctx: &Context, size: [f32; 2], events: Vec<Event>, controls: &mut Controls) -> FullOutput {
    crate::ui_frame::run(
        ctx,
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]))),
            events,
            ..Default::default()
        },
        |root| {
            crate::panel::tool_panel(root, |ui| {
                ui.horizontal_wrapped(|ui| controls.toolbar(ui));
            });
        },
    )
}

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

fn open_settings(ctx: &Context, controls: &mut Controls) -> FullOutput {
    let layout = frame(ctx, WIDE, Vec::new(), controls);
    if find(&layout, "显示路径面包屑").is_some() {
        return layout;
    }
    frame(
        ctx,
        WIDE,
        click(rect(&layout, "选择设置").center()),
        controls,
    );
    frame(ctx, WIDE, Vec::new(), controls)
}

#[test]
fn mode_switch_emits_one_request_and_clicking_the_active_mode_does_nothing() {
    let mut controls = Controls::default();
    let ctx = ui_context();
    let layout = frame(&ctx, WIDE, Vec::new(), &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&layout, "层次").center()),
        &mut controls,
    );
    assert_eq!(
        controls.take_request(),
        Some(Request::Mode(SelectionMode::Hierarchical))
    );
    assert_eq!(
        controls.projection.mode,
        SelectionMode::Direct,
        "未确认的切换不生效"
    );
    controls.projection.mode = SelectionMode::Hierarchical;

    let layout = frame(&ctx, WIDE, Vec::new(), &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&layout, "层次").center()),
        &mut controls,
    );
    assert_eq!(
        controls.take_request(),
        None,
        "当前模式再点一次不应重复发请求"
    );

    let layout = frame(&ctx, WIDE, Vec::new(), &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&layout, "直接").center()),
        &mut controls,
    );
    assert_eq!(
        controls.take_request(),
        Some(Request::Mode(SelectionMode::Direct))
    );
    assert_eq!(controls.projection.mode, SelectionMode::Hierarchical);
}

#[test]
fn breadcrumb_and_leave_button_request_the_clicked_depth() {
    let mut controls = Controls::default();
    let ctx = ui_context();

    // 直接模式不显示退出一级和面包屑，省出工具栏空间。
    controls.projection.path = vec!["组A".into()];
    let direct = frame(&ctx, WIDE, Vec::new(), &mut controls);
    assert!(find(&direct, "退出一级").is_none());
    assert!(find(&direct, ROOT).is_none());
    assert!(find(&direct, "组A").is_none());
    assert!(find(&direct, "直接").is_some());
    controls.projection.path = Vec::new();
    controls.projection.mode = SelectionMode::Hierarchical;

    // 根范围：只有“根”，退出一级不可用。
    let root = frame(&ctx, WIDE, Vec::new(), &mut controls);
    rect(&root, ROOT);
    frame(
        &ctx,
        WIDE,
        click(rect(&root, "退出一级").center()),
        &mut controls,
    );
    assert_eq!(controls.take_request(), None, "根范围没有可退出的组合");

    controls.projection.path = vec!["组A".into(), "子B".into(), "零件C".into()];
    assert!(controls.take_request().is_none(), "投影更新不产生请求");
    let layout = frame(&ctx, WIDE, Vec::new(), &mut controls);
    for name in ["根", "组A", "子B", "零件C", "退出一级"] {
        rect(&layout, name);
    }
    // 退出一级：从 3 层退到 2 层。
    frame(
        &ctx,
        WIDE,
        click(rect(&layout, "退出一级").center()),
        &mut controls,
    );
    assert_eq!(controls.take_request(), Some(Request::Leave(2)));
    assert_eq!(controls.projection.path.len(), 3, "路径仍由接线方回写");

    // 点击祖先面包屑：组A 回到路径长度 1。
    let layout = frame(&ctx, WIDE, Vec::new(), &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&layout, "组A").center()),
        &mut controls,
    );
    assert_eq!(controls.take_request(), Some(Request::Leave(1)));

    // 根：回到路径长度 0。
    let layout = frame(&ctx, WIDE, Vec::new(), &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&layout, ROOT).center()),
        &mut controls,
    );
    assert_eq!(controls.take_request(), Some(Request::Leave(0)));

    // 当前层只是标签，点击不产生请求。
    let layout = frame(&ctx, WIDE, Vec::new(), &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&layout, "零件C").center()),
        &mut controls,
    );
    assert_eq!(controls.take_request(), None);

    // 接线方回写空路径后，面包屑回到根。
    controls.projection.path = Vec::new();
    let root = frame(&ctx, WIDE, Vec::new(), &mut controls);
    assert!(find(&root, "组A").is_none());
    assert!(find(&root, ROOT).is_some());
}

#[test]
fn narrow_toolbar_folds_middle_crumbs_into_a_menu() {
    let mut controls = Controls::default();
    controls.projection.mode = SelectionMode::Hierarchical;
    controls.projection.path = vec![
        "很长的组合名称甲".into(),
        "很长的组合名称乙".into(),
        "很长的组合名称丙".into(),
    ];
    let ctx = ui_context();

    // 宽屏：整条路径都画出来。
    let wide = frame(&ctx, [1400.0, 400.0], Vec::new(), &mut controls);
    for name in [
        ROOT,
        "很长的组合名称甲",
        "很长的组合名称乙",
        "很长的组合名称丙",
    ] {
        assert!(find(&wide, name).is_some(), "宽屏应显示：{name}");
    }
    assert!(find(&wide, FOLD).is_none());

    // 窄屏：中间层折叠进“…”菜单，当前层和入口仍在。
    let narrow = frame(&ctx, NARROW, Vec::new(), &mut controls);
    assert!(find(&narrow, FOLD).is_some(), "窄屏应出现折叠菜单");
    assert!(find(&narrow, "很长的组合名称丙").is_some());
    assert!(find(&narrow, "很长的组合名称甲").is_none());
    assert!(find(&narrow, "很长的组合名称乙").is_none());
    for label in ["直接", "层次", "退出一级", "选择设置"] {
        assert!(find(&narrow, label).is_some(), "窄屏仍应显示：{label}");
    }

    // 展开菜单：被收起的祖先逐层列出，点击后按该层深度退出。
    frame(
        &ctx,
        NARROW,
        click(rect(&narrow, FOLD).center()),
        &mut controls,
    );
    let menu = frame(&ctx, NARROW, Vec::new(), &mut controls);
    rect(&menu, "很长的组合名称甲");
    rect(&menu, ROOT);
    let entry = rect(&menu, "很长的组合名称乙");
    frame(&ctx, NARROW, click(entry.center()), &mut controls);
    assert_eq!(controls.take_request(), Some(Request::Leave(2)));
}

#[test]
fn settings_menu_only_proposes_the_edited_field() {
    let mut controls = Controls::default();
    controls.projection.mode = SelectionMode::Hierarchical;
    controls.projection.path = vec!["组A".into()];
    let ctx = ui_context();
    let menu = open_settings(&ctx, &mut controls);
    for text in [
        "显示路径面包屑",
        "显示当前范围虚线框",
        "淡化范围外对象",
        "淡化程度",
        "双击范围外退出一级",
    ] {
        rect(&menu, text);
    }

    frame(
        &ctx,
        WIDE,
        click(rect(&menu, "显示路径面包屑").center()),
        &mut controls,
    );
    assert_eq!(
        controls.take_request(),
        Some(Request::Setting(Setting::ShowPath(false)))
    );
    assert!(controls.projection.options.show_path);
    controls.projection.options.show_path = false;
    let layout = frame(&ctx, WIDE, Vec::new(), &mut controls);
    assert!(find(&layout, "组A").is_none(), "关闭偏好后不再画面包屑");
    assert!(find(&layout, "退出一级").is_some());

    let menu = open_settings(&ctx, &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&menu, "淡化范围外对象").center()),
        &mut controls,
    );
    assert_eq!(
        controls.take_request(),
        Some(Request::Setting(Setting::Fade(false)))
    );
    assert!(controls.projection.options.fade);

    let menu = open_settings(&ctx, &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&menu, "显示当前范围虚线框").center()),
        &mut controls,
    );
    assert_eq!(
        controls.take_request(),
        Some(Request::Setting(Setting::ShowFrame(false)))
    );

    let menu = open_settings(&ctx, &mut controls);
    frame(
        &ctx,
        WIDE,
        click(rect(&menu, "双击范围外退出一级").center()),
        &mut controls,
    );
    assert_eq!(
        controls.take_request(),
        Some(Request::Setting(Setting::OutsideExit(false)))
    );
    assert!(controls.projection.options.outside_exit);
}
