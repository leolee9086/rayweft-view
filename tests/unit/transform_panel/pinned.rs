//! 不开原生窗口，点击真实按钮并把副本发出的动作交给文档。
use super::*;
use bevy_ecs::world::World;
use rayweft_view::{
    hierarchy::Trees,
    transforms::{
        Transforms,
        clips::{Clip, clip},
        modifiers::Modifiers,
    },
};
use std::sync::Arc;

fn click(mut draw: impl FnMut(Vec<egui::Event>) -> egui::FullOutput, label: &str) {
    draw(vec![]);
    let pos = label_center(&draw(vec![]), label);
    for pressed in [true, false] {
        draw(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
}

fn open(main: &mut Editor, w: &mut World, label: &str) -> anyhow::Result<Pinned> {
    let frame = frames();
    click(|events| frame(main, events), label);
    Ok(main.take_pin(w)?.expect("按钮没有生成绑定"))
}

fn edit(pin: &mut Pinned, w: &mut World, main: &Editor, label: &str) {
    let ctx = egui::Context::default();
    let modifiers = Arc::new(Modifiers::default());
    assert!(pin.sync(w, main, &modifiers).is_some());
    click(
        |events| {
            crate::ui_frame::run(
                &ctx,
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    pin.show(ui, w, main, &modifiers);
                },
            )
        },
        label,
    );
}

#[test]
fn pinned_clip_ignores_later_selection_and_follows_document_history() -> anyhow::Result<()> {
    let mut w = World::new();
    let config = || Clip {
        enabled: true,
        shape: rayweft_view::clipping::ClipVolume::new([Some(-1.); 3], [Some(1.); 3]).unwrap(),
        filter: Default::default(),
    };
    let (a, ()) =
        Transforms.create_clip(&mut w, "同名", glam::Mat4::IDENTITY, config(), |_, _| {
            Ok(())
        })?;
    let (b, ()) =
        Transforms.create_clip(&mut w, "同名", glam::Mat4::IDENTITY, config(), |_, _| {
            Ok(())
        })?;
    let mut main = Editor::default();
    Trees.select(&mut w, a)?;
    main.focus_entity(Transforms.transform_row(&w, a));
    main.change_marks(&mut w, Marks::Toggle(b))?;
    let mut pin = open(&mut main, &mut w, "打开绑定副本")?;
    let mut other = open(&mut main, &mut w, "打开绑定副本")?;
    let modifiers = Arc::new(Modifiers::default());
    assert_eq!(other.sync(&w, &main, &modifiers), Some(true));
    assert_eq!(other.sync(&w, &main, &modifiers), Some(false));
    other.editor.rotation = [0., 30., 0.];
    Trees.select(&mut w, b)?;
    main.focus_entity(Transforms.transform_row(&w, b));
    main.open = false;
    edit(&mut pin, &mut w, &main, "启用裁剪");
    let Some(Action::Operation(op)) = pin.editor.pending.take() else {
        panic!("未生成裁剪操作")
    };
    op.execute(&Transforms, &mut w, &mut |_, _| Ok((1, false)))?;
    assert!(!clip(&w, a).unwrap().enabled && clip(&w, b).unwrap().enabled);
    assert!(main.pending.is_none() && main.showing_entity(Some(b)));
    assert_eq!(Trees.selected(&w), Some(b));
    assert_eq!(other.sync(&w, &main, &modifiers), Some(true));
    assert_eq!(other.editor.rotation, [0., 30., 0.]);
    drop(pin);
    Transforms.replay_with(&mut w, false, |_, _| Ok((1, false)))?;
    assert_eq!(other.sync(&w, &main, &modifiers), Some(true));
    assert!(clip(&w, a).unwrap().enabled);
    let mut next = World::new();
    let (same, ()) = Transforms.create_clip(
        &mut next,
        "同名",
        glam::Mat4::IDENTITY,
        config(),
        |_, _| Ok(()),
    )?;
    assert_eq!(same, a);
    assert!(other.sync(&next, &main, &modifiers).is_none());
    Ok(())
}

#[test]
fn pinned_group_only_loses_deleted_members_and_never_edits_an_outsider() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = Transforms.group(&mut w, None, "一")?;
    let b = Transforms.group(&mut w, None, "二")?;
    let c = Transforms.group(&mut w, None, "外")?;
    let mut main = Editor::default();
    Trees.select(&mut w, a)?;
    main.focus_entity(Transforms.transform_row(&w, a));
    main.change_marks(&mut w, Marks::Extend(vec![a, b]))?;
    let mut pin = open(&mut main, &mut w, "绑定勾选的 2 项")?;
    main.change_marks(&mut w, Marks::Clear)?;
    main.change_marks(&mut w, Marks::Toggle(c))?;
    main.focus_entity(None);
    let modifiers = Arc::new(Modifiers::default());
    assert!(pin.sync(&w, &main, &modifiers).is_some());
    Transforms.delete_branch(&mut w, a, |_, _| Ok(()))?;
    assert_eq!(pin.sync(&w, &main, &modifiers), Some(true));
    assert!(pin.editor.showing_entity(Some(b)) && !pin.editor.checked(a));
    // 绑定副本的世界增量只作用于冻结成员，不跟随主窗后来的选择。
    pin.editor.shift = [0.5, 0., 0.];
    pin.editor.live_world(true, true, true, true);
    let Some(Action::Operation(op)) = pin.editor.pending.take() else {
        panic!("未生成组变换")
    };
    op.run(&Transforms, &mut w, &mut |_, _| Ok((1, false)))?;
    assert_eq!(
        Transforms.transform_row(&w, b).unwrap().position,
        [0.5, 0., 0.]
    );
    assert_eq!(Transforms.transform_row(&w, c).unwrap().position, [0.; 3]);
    pin.editor.reset_world();
    // 实体属性的即时位姿也只提交到绑定成员。
    pin.editor.position = [1., 2., 3.];
    pin.editor.live_pose(true, true, true);
    let Some(Action::Operation(op)) = pin.editor.pending.take() else {
        panic!("未生成局部变换")
    };
    op.run(&Transforms, &mut w, &mut |_, _| Ok((1, false)))?;
    assert_eq!(
        Transforms.transform_row(&w, b).unwrap().position,
        [1., 2., 3.]
    );
    assert_eq!(Transforms.transform_row(&w, c).unwrap().position, [0.; 3]);
    Transforms.delete_branch(&mut w, b, |_, _| Ok(()))?;
    assert!(pin.sync(&w, &main, &modifiers).is_none());
    Ok(())
}
