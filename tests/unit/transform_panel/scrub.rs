//! 从 egui 真实绘制的按钮发出手势，再把请求交给已挂载的 Gizmos 与文档历史。
use super::{Action, Editor, frames, label_center};
use bevy_ecs::world::World;
use egui::{Event, Pos2, vec2};
use glam::{Mat4, Vec3};
use rayweft_view::{
    gizmos::{AffineHandles, GizmoPlugin, Gizmos, HandleSpec, Shape3, TranslationHandles},
    scene::Node,
    transforms::{TransformPlugin, Transforms},
};

type Frame = dyn Fn(&mut Editor, Vec<Event>) -> egui::FullOutput;

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    }
}

fn press(frame: &Frame, editor: &mut Editor, text: &str) -> Pos2 {
    let pos = label_center(&frame(editor, vec![]), text);
    frame(editor, vec![Event::PointerMoved(pos), button(pos, true)]);
    pos
}

fn switch(frame: &Frame, editor: &mut Editor, text: &str) {
    let pos = press(frame, editor, text);
    frame(editor, vec![button(pos, false)]);
    assert!(editor.pending.is_none());
}

fn start(frame: &Frame, editor: &mut Editor, text: &str) -> Pos2 {
    let pos = press(frame, editor, text);
    frame(editor, vec![Event::PointerMoved(pos + vec2(15., 0.))]);
    assert!(editor.numeric_dragging());
    pos
}

fn send(editor: &mut Editor, api: &Gizmos, w: &mut World) -> anyhow::Result<()> {
    match editor.pending.take().expect("应当发出手势") {
        Action::StartDrag(ids, name, pivot, mode) => {
            api.begin_with_pivot(w, ids, name, false, pivot, mode)
        }
        Action::Drag(raw, end) => api.sample(w, None, Some(raw), end, |_, _| Ok(())),
        _ => panic!("数值拖动不能绕开手柄事务"),
    }
}

/// 同一套已挂载插件：平移时控件冻结，下一手旋转改用提交后的世界中心。
fn follow_selection_center(
    editor: &mut Editor,
    api: &Gizmos,
    w: &mut World,
    frame: &Frame,
    [a, b]: [bevy_ecs::entity::Entity; 2],
) -> anyhow::Result<()> {
    use rayweft_view::{gizmos::Gesture, transforms::PivotMode};
    let point = |w: &World, id| w.get::<Node>(id).unwrap().global.w_axis.truncate();
    let before = [1.5, 0.5, 0.];
    let after = [2.5, 0.5, 0.];
    editor.set_center(
        Transforms.selection_center_handles(w, &editor.marked),
        PivotMode::SelectionCenter,
    );
    assert_eq!(editor.pivot, before);
    let start_x = start(frame, editor, "↔ X");
    send(editor, api, w)?;
    assert_eq!(w.resource::<Gesture>().pivot, before);
    let end = start_x + vec2(100., 0.);
    frame(editor, vec![Event::PointerMoved(end)]);
    send(editor, api, w)?;
    assert_eq!(point(w, a), Vec3::X);
    assert!(!editor.refresh_center(&Transforms, w));
    assert_eq!(editor.pivot, before);
    frame(editor, vec![button(end, false)]);
    send(editor, api, w)?;
    editor.invalidate_center();
    assert!(editor.refresh_center(&Transforms, w));
    assert!(!editor.refresh_center(&Transforms, w));
    assert_eq!(editor.world_pivot(editor.row.as_ref().unwrap()), after);

    switch(frame, editor, "旋转");
    let end = start(frame, editor, "Z °") + vec2(90., 0.);
    send(editor, api, w)?;
    assert_eq!(w.resource::<Gesture>().pivot, after);
    frame(editor, vec![Event::PointerMoved(end)]);
    send(editor, api, w)?;
    assert!(point(w, a).abs_diff_eq(Vec3::new(3., -1., 0.), 1e-5));
    assert!(point(w, b).abs_diff_eq(Vec3::new(2., 2., 0.), 1e-5));
    editor.cancel_drag();
    send(editor, api, w)?;
    frame(editor, vec![button(end, false)]);
    editor.invalidate_center();
    assert!(editor.refresh_center(&Transforms, w));
    assert_eq!(editor.pivot, after);
    assert_eq!(point(w, a), Vec3::X);

    // 窗口关闭时也可能有外部命令；重新点选另一行不能丢掉待刷新标志。
    editor.open = false;
    Transforms.undo(w)?;
    editor.invalidate_center();
    editor.focus_entity(Transforms.transform_row(w, b));
    assert!(editor.refresh_center(&Transforms, w));
    assert_eq!(editor.pivot, before);
    Transforms.redo(w)?;
    editor.invalidate_center();
    assert!(editor.refresh_center(&Transforms, w));
    assert_eq!(editor.pivot, after);
    Transforms.undo(w)?;
    editor.focus_entity(Transforms.transform_row(w, a));
    editor.fix_pivot();
    Ok(())
}

#[test]
fn mode_drives_shared_pivot_history_and_unload() -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = cordis::Context::new();
    macro_rules! mount {
        ($p:expr) => {
            rt.block_on(ctx.spawn(cordis::PreparedPlugin::from_input($p, ())))
                .map_err(|e| anyhow::anyhow!("{e}"))?
        };
    }
    let _transform = mount!(TransformPlugin);
    let _gizmo = mount!(GizmoPlugin);
    let _move = mount!(TranslationHandles);
    let affine = mount!(AffineHandles);
    let api = ctx.try_service::<Gizmos>()?;
    let mut world = World::new();
    let mut spawn = |p| {
        let m = Mat4::from_translation(p);
        world
            .spawn(Node {
                source_index: 0,
                parent: None,
                local: m,
                global: m,
            })
            .id()
    };
    let a = spawn(Vec3::ZERO);
    let b = spawn(Vec3::new(3., 1., 0.));
    let positions =
        |w: &World| [a, b].map(|id| w.get::<Node>(id).unwrap().global.w_axis.truncate());
    let original = positions(&world);
    let mut editor = Editor::default();
    editor.focus_entity(Transforms.transform_row(&world, a));
    editor.set_handles(api.handles());
    editor.marked = [a, b].map(|id| id.to_bits().to_string()).into();
    let frame = frames();
    frame(&mut editor, vec![]);
    follow_selection_center(&mut editor, &api, &mut world, &frame, [a, b])?;
    assert_eq!(positions(&world), original);
    editor.pivot = [1., 1., 0.];

    switch(&frame, &mut editor, "旋转");
    let p = start(&frame, &mut editor, "Z °");
    send(&mut editor, &api, &mut world)?;
    for dx in [45., 90.] {
        frame(&mut editor, vec![Event::PointerMoved(p + vec2(dx, 0.))]);
        send(&mut editor, &api, &mut world)?;
    }
    let [x, y] = positions(&world);
    assert!(x.abs_diff_eq(Vec3::new(2., 0., 0.), 1e-5));
    assert!(y.abs_diff_eq(Vec3::new(1., 3., 0.), 1e-5));
    frame(&mut editor, vec![button(p + vec2(90., 0.), false)]);
    send(&mut editor, &api, &mut world)?;
    Transforms.undo(&mut world)?;
    assert_eq!(positions(&world), original);

    switch(&frame, &mut editor, "缩放");
    let p = start(&frame, &mut editor, "X ×");
    send(&mut editor, &api, &mut world)?;
    frame(&mut editor, vec![Event::PointerMoved(p + vec2(100., 0.))]);
    send(&mut editor, &api, &mut world)?;
    assert_eq!(positions(&world), [-Vec3::X, Vec3::new(5., 1., 0.)]);
    editor.cancel_drag();
    send(&mut editor, &api, &mut world)?;
    frame(&mut editor, vec![button(p + vec2(100., 0.), false)]);
    assert_eq!(positions(&world), original);
    // 取消的缩放没有截断原旋转的重做分支。
    Transforms.redo(&mut world)?;
    assert_eq!(positions(&world), [x, y]);
    Transforms.undo(&mut world)?;

    let p = start(&frame, &mut editor, "等比 ×");
    send(&mut editor, &api, &mut world)?;
    rt.block_on(affine.dispose())?;
    editor.set_handles(api.handles());
    let end = p - vec2(100., 0.);
    frame(
        &mut editor,
        vec![Event::PointerMoved(end), button(end, false)],
    );
    send(&mut editor, &api, &mut world)?;
    assert_eq!(
        positions(&world),
        [Vec3::new(0.5, 0.5, 0.), Vec3::new(2., 1., 0.)]
    );
    Transforms.undo(&mut world)?;
    assert_eq!(positions(&world), original);
    // 已开始的手势完成后，新手势只来自尚在的移动插件。
    let _ = label_center(&frame(&mut editor, vec![]), "↔ X");
    Ok(())
}

#[test]
fn same_axis_extensions_keep_their_rule_names_and_single_pivot() -> anyhow::Result<()> {
    let mut w = World::new();
    let m = Mat4::from_translation(Vec3::Y);
    let id = w
        .spawn(Node {
            source_index: 0,
            parent: None,
            local: m,
            global: m,
        })
        .id();
    let mut editor = Editor::default();
    editor.focus_entity(Transforms.transform_row(&w, id));
    editor.set_handles(
        ["snap", "plain"]
            .map(|name| HandleSpec::new(name, Shape3::Ring(Vec3::X.to_array()), [255; 3], 80.))
            .into(),
    );
    let frame = frames();
    frame(&mut editor, vec![]);
    start(&frame, &mut editor, "snap °");
    let Some(Action::StartDrag(ids, name, Some(pivot), _)) = editor.pending.take() else {
        panic!("没有使用已挂载的旋转约束")
    };
    assert_eq!(ids, [id.to_bits().to_string()]);
    assert_eq!(name, "snap");
    assert_eq!(pivot, Vec3::Y.to_array());
    Ok(())
}
