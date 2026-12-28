//! 用两套独立的 egui 上下文驱动真实树、检查器、文档命令和撤销栈，不创建桌面窗口。
use super::*;
use crate::outliner::Outline;
use bevy_ecs::{entity::Entity, world::World};
use egui::{Event, Modifiers as Keys, PointerButton, Pos2};
use glam::{Mat4, Vec3};
use rayweft_view::{
    archive::{Contents, Export, Usd},
    clipping::{ClipVolume, Filter},
    hierarchy::Trees,
    import::ModelFormat,
    preview::outline::Ink,
    scene::{Geometry, Node, Primitive},
    transforms::{
        SceneChange, Transforms,
        clips::{Clip, clip},
        modifiers::Modifiers,
    },
};

struct Panels {
    world: World,
    current: Entity,
    tree: Outline,
    editor: Editor,
    list: egui::Context,
    props: egui::Context,
}

impl Panels {
    fn load() -> anyhow::Result<(Self, [Entity; 4])> {
        let mut w = World::new();
        let group = Transforms.group(&mut w, None, "一组")?;
        let mesh = Geometry(
            vec![Primitive {
                positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
                indices: vec![0, 1, 2],
                normals: vec![],
                uv: vec![],
                color: [1.; 4],
                image: None,
                material: Some(0),
            }]
            .into(),
        );
        let mut spawn = |i: usize, name, parent| -> anyhow::Result<Entity> {
            let pose = Mat4::from_translation(Vec3::X * i as f32);
            let id = w
                .spawn((
                    Node {
                        source_index: i,
                        parent,
                        local: pose,
                        global: pose,
                    },
                    mesh.clone(),
                ))
                .id();
            Transforms.rename(&mut w, id, name)?;
            Ok(id)
        };
        let a = spawn(1, "甲板", Some(group))?;
        let b = spawn(2, "乙板", Some(group))?;
        let c = spawn(3, "丙板", None)?;
        let (current, ()) = Transforms.create_clip(
            &mut w,
            "当前框",
            Mat4::IDENTITY,
            Clip {
                shape: ClipVolume::new([Some(-4.); 3], [Some(4.); 3])?,
                enabled: true,
                filter: Default::default(),
            },
            |_, _| Ok(()),
        )?;
        Trees.select(&mut w, current)?;
        let mut tree = Outline::default();
        tree.invalidate();
        tree.reveal(Trees.get(&mut w), current);
        let mut editor = Editor::default();
        editor.focus_entity(Transforms.transform_row(&w, current));
        let mut panels = Self {
            world: w,
            current,
            tree,
            editor,
            list: Default::default(),
            props: Default::default(),
        };
        panels.sync();
        Ok((panels, [group, a, b, c]))
    }

    fn sync(&mut self) {
        self.editor.sync_modifiers(
            &std::sync::Arc::new(Modifiers::default()),
            &self.world,
            Some(self.current),
        );
        self.editor.prepare_targets(&Trees, &mut self.world);
    }

    fn frame(&mut self, tree: bool, modifiers: Keys, events: Vec<Event>) -> egui::FullOutput {
        let ctx = if tree { &self.list } else { &self.props };
        let mut clicked = None;
        let output = crate::ui_frame::run(
            ctx,
            egui::RawInput {
                events: std::iter::once(Event::ModifiersChanged(modifiers))
                    .chain(events)
                    .collect(),
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(410., 920.),
                )),
                ..Default::default()
            },
            |ui| {
                if tree {
                    clicked = self
                        .tree
                        .show(ui, &mut self.world, None, Some(&self.editor));
                } else {
                    self.editor.show(ui, |_| panic!("不应取世界中心"));
                }
            },
        );
        assert!(clicked.is_none(), "勾选不能切走主选");
        if let Some(change) = self.tree.marks.take() {
            self.editor.change_marks(&mut self.world, change).unwrap();
            self.sync();
        }
        assert_eq!(Trees.selected(&self.world), Some(self.current));
        assert!(self.editor.showing_entity(Some(self.current)));
        assert_eq!(self.tree.selected, Some(self.current));
        assert_eq!(
            self.editor
                .outline_roots(Some(self.current))
                .collect::<Vec<_>>(),
            [self.current]
        );
        output
    }

    fn click(&mut self, tree: bool, label: &str, keys: Keys) {
        self.frame(tree, keys, vec![]);
        let frame = self.frame(tree, keys, vec![]);
        let mut pos = label_center(&frame, label);
        if tree && keys == Keys::NONE && !matches!(label, "清空选择" | "清空候选") {
            // 取同一行实际绘制的复选框，不从内部状态绕过鼠标命中。
            pos = frame
                .shapes
                .iter()
                .filter_map(|s| {
                    if let egui::Shape::Rect(r) = &s.shape
                        && (r.rect.center().y - pos.y).abs() < 3.
                        && r.rect.width() < 30.
                    {
                        Some(r.rect.center())
                    } else {
                        None
                    }
                })
                .max_by(|a, b| a.x.total_cmp(&b.x))
                .expect("右侧勾选框");
        }
        for pressed in [true, false] {
            self.frame(
                tree,
                keys,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: keys,
                    },
                ],
            );
        }
    }

    fn mark(&mut self, name: &str) {
        self.click(true, name, Keys::NONE);
    }
    fn filter(&self) -> &Filter {
        &clip(&self.world, self.current).unwrap().filter
    }
    fn hint(&self, ink: Ink, expected: &[Entity]) {
        let (color, ids) = self
            .editor
            .clip_hint(&self.world, Some(self.current))
            .unwrap();
        assert_eq!(color, ink);
        assert_eq!(**ids, expected.iter().copied().collect());
    }
    fn commit(&mut self, label: &str) -> anyhow::Result<()> {
        self.click(false, label, Keys::NONE);
        let Some(Action::Operation(op)) = self.editor.pending.take() else {
            panic!("控件 {label} 没有提交");
        };
        op.run(&Transforms, &mut self.world, &mut |_, change| {
            assert!(matches!(change, SceneChange::Clip(id) if id == self.current));
            Ok((1, false))
        })?;
        self.sync();
        Ok(())
    }
}

#[test]
fn tree_range_and_clip_lists_roundtrip() -> anyhow::Result<()> {
    let (mut p, [group, a, b, c]) = Panels::load()?;
    let first = p.frame(true, Keys::NONE, vec![]);
    label_center(&first, "未绑定·全裁");
    assert!(p.filter().accepts(c));
    p.mark("甲板");
    p.hint(Ink::Candidate, &[a]);
    // 候选不是导出选集：选中仍然是裁剪框自己。
    assert_eq!(Trees.members(&p.world).collect::<Vec<_>>(), [p.current]);
    assert!(p.editor.export_roots(&p.world).is_err());
    p.click(true, "乙板", Keys::SHIFT);
    p.hint(Ink::Candidate, &[a, b]);
    p.click(true, "甲板", Keys::CTRL);
    assert!(!p.editor.checked(a) && p.editor.checked(b));
    p.mark("一组");
    assert!(p.editor.checked(group));
    p.hint(Ink::Candidate, &[a, b]);
    p.commit("添加包含")?;
    assert_eq!(p.filter().include, Some([a, b].into()));
    assert!(!p.filter().accepts(c));
    p.hint(Ink::Include, &[a, b]);
    p.mark("清空候选");
    assert_eq!(p.editor.checked_count(), 0);
    p.hint(Ink::Include, &[a, b]);
    p.mark("乙板");
    p.commit("添加排除")?;
    p.hint(Ink::Exclude, &[b]);
    assert!(p.filter().accepts(a) && !p.filter().accepts(b));
    let tree = p.frame(true, Keys::NONE, vec![]);
    label_center(&tree, "包含");
    label_center(&tree, "排除");
    p.click(false, "包含", Keys::NONE);
    p.hint(Ink::Include, &[a]);
    p.click(false, "排除", Keys::NONE);
    p.hint(Ink::Exclude, &[b]);
    let frozen = Export::capture(
        &mut p.world,
        Contents {
            enabled: true,
            items: vec![(0, "白板".into(), Default::default())],
        },
        true,
    )?;
    p.commit("解除排除")?;
    assert!(p.filter().accepts(b));
    for redo in [false, true] {
        Transforms.replay_with(&mut p.world, redo, |_, change| {
            assert!(matches!(change, SceneChange::Clip(id) if id == p.current));
            Ok(())
        })?;
        p.sync();
        assert_eq!(p.filter().accepts(b), redo);
        assert!(p.editor.checked(b));
    }
    p.commit("替换包含")?;
    assert_eq!(p.filter().include, Some([b].into()));
    p.commit("移出包含")?;
    assert_eq!(p.filter().include, Some(Default::default()));
    assert!(!p.filter().accepts(a) && !p.filter().accepts(b));
    label_center(&p.frame(true, Keys::NONE, vec![]), "未绑定·不裁");
    p.commit("恢复全部")?;
    assert_eq!(*p.filter(), Filter::default());
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("过滤名单.usda");
    frozen.save(&path)?;
    let mut loaded = Usd.open(&path)?;
    let tree = Trees.get(&mut loaded.world);
    let [id, a, b, c] = ["当前框", "甲板", "乙板", "丙板"].map(|label| tree.search(None, label)[0]);
    let saved = &clip(&loaded.world, id).unwrap().filter;
    assert_eq!(saved.include, Some([a, b].into()));
    assert_eq!(saved.exclude, [b].into());
    assert!(saved.accepts(a) && !saved.accepts(b) && !saved.accepts(c));
    Ok(())
}

#[test]
fn empty_clip_badge_distinguishes_scope_enable_and_binding() -> anyhow::Result<()> {
    use rayweft_view::{
        camera::{ClipSet, Orbit},
        transforms::CameraEdit,
    };
    let (mut p, [_, a, _, _]) = Panels::load()?;
    Transforms.attach_camera(&mut p.world, Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.));
    p.tree.invalidate();
    let empty = ClipSet::empty(&p.world);
    Transforms.edit_camera(&mut p.world, CameraEdit::Clips(empty))?;
    let tree = p.frame(true, Keys::NONE, vec![]);
    label_center(&tree, "未绑定·机位未用");
    assert!(
        tree.shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == "未绑定·机位未用" && t.fallback_color == egui::Color32::LIGHT_RED))
    );
    p.commit("启用裁剪")?;
    label_center(&p.frame(true, Keys::NONE, vec![]), "未绑定·停用");
    p.mark("甲板");
    p.commit("添加包含")?;
    assert!(p.filter().accepts(a));
    p.commit("启用裁剪")?;
    label_center(&p.frame(true, Keys::NONE, vec![]), "机位未用");
    Transforms.edit_camera(&mut p.world, CameraEdit::Clips(ClipSet::default()))?;
    label_center(&p.frame(true, Keys::NONE, vec![]), "裁剪框");
    Ok(())
}

#[test]
fn incremental_lists_and_group_membership_are_independent() -> anyhow::Result<()> {
    let (mut p, [group, a, b, c]) = Panels::load()?;
    p.mark("一组");
    p.commit("添加排除")?;
    assert_eq!(p.filter().exclude, [a, b].into());
    Transforms.reparent(&mut p.world, c, Some(group))?;
    p.tree.invalidate();
    p.sync();
    assert!(p.filter().accepts(c));
    p.click(false, "候选", Keys::NONE);
    p.hint(Ink::Candidate, &[a, b, c]);
    p.mark("清空候选");
    p.mark("丙板");
    p.commit("添加排除")?;
    assert_eq!(p.filter().exclude, [a, b, c].into());
    p.commit("替换排除")?;
    assert_eq!(p.filter().exclude, [c].into());
    p.commit("添加包含")?;
    assert!(p.filter().accepts(c));
    assert!(p.filter().exclude.is_empty());
    p.mark("清空候选");
    p.mark("甲板");
    p.commit("添加包含")?;
    assert_eq!(p.filter().include, Some([a, c].into()));
    p.commit("添加排除")?;
    p.commit("取消包含限制")?;
    assert_eq!(p.filter().include, None);
    assert_eq!(p.filter().exclude, [a].into());
    p.click(false, "添加排除", Keys::NONE);
    assert!(p.editor.pending.is_none(), "无变化不能生成新历史");
    p.editor.forget(a);
    assert_eq!(p.editor.checked_count(), 0);
    p.editor.deferred_cancel = true;
    assert!(
        p.editor
            .change_marks(&mut p.world, Marks::Toggle(b))
            .is_err()
    );
    assert!(!p.editor.checked(b));
    Ok(())
}

#[test]
fn clip_mode_property_context_menu_targets_current_clip_not_candidates() -> anyhow::Result<()> {
    let (mut p, [_, _, _, _]) = Panels::load()?;
    p.mark("甲板");
    assert_eq!(Trees.members(&p.world).collect::<Vec<_>>(), [p.current]);
    assert!(p.editor.export_roots(&p.world).is_err());
    let first = p.frame(false, Keys::NONE, vec![]);
    let title =
        label_position(&first, |text| text.starts_with("裁剪框 · 当前框")).expect("属性标题未出现");
    for pressed in [true, false] {
        let _ = p.frame(
            false,
            Keys::NONE,
            vec![
                Event::PointerMoved(title),
                Event::PointerButton {
                    pos: title,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Keys::NONE,
                },
            ],
        );
    }
    let shown = p.frame(false, Keys::NONE, vec![]);
    let menu = label_position(&shown, |text| text == "另存选中…").expect("属性右键菜单未出现");
    for pressed in [true, false] {
        let _ = p.frame(
            false,
            Keys::NONE,
            vec![
                Event::PointerMoved(menu),
                Event::PointerButton {
                    pos: menu,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Keys::NONE,
                },
            ],
        );
    }
    assert!(matches!(
        p.editor.save_request.take(),
        Some(SaveRequest::Row(id)) if id == p.current
    ));
    assert_eq!(Trees.members(&p.world).collect::<Vec<_>>(), [p.current]);
    assert!(p.editor.export_roots(&p.world).is_err());
    Ok(())
}
