//! 显示状态、显隐规则与裁剪选择的整场保存、选区另存、追加与旧档迁移。
use anyhow::Result;
use bevy_ecs::prelude::{Entity, World};
use glam::{Mat4, Vec3};
use rayweft_view::{
    archive::{Contents, Export, Usd},
    camera::{ClipSet, Orbit, ViewEdit, Views},
    clipping::ClipVolume,
    display::{self, Edit, Rule},
    hierarchy::Trees,
    import::ModelFormat,
    scene::{Document, Geometry, Node, Primitive},
    transforms::{CameraEdit, Transforms, clips::Clip},
};
use std::{collections::HashSet, fs};

fn mesh(slot: usize) -> Geometry {
    Geometry(
        vec![Primitive {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            normals: vec![],
            uv: vec![],
            image: None,
            color: [1.; 4],
            material: Some(slot),
        }]
        .into(),
    )
}

struct Fixture {
    doc: Document,
    outer: Entity,
    a: Entity,
    b: Entity,
    c: Entity,
    clip: Entity,
}

/// 组合{甲, 乙} 与根节点 丙，外加一个裁剪框；都是带网格的独立实例。
fn fixture() -> Result<Fixture> {
    let mut w = World::new();
    let outer = Transforms.group(&mut w, None, "组合")?;
    let leaf = |w: &mut World, name: &str| -> Result<Entity> {
        let id = w
            .spawn((
                Node {
                    source_index: 0,
                    parent: None,
                    local: Mat4::IDENTITY,
                    global: Mat4::IDENTITY,
                },
                mesh(0),
            ))
            .id();
        Transforms.rename(w, id, name)?;
        Ok(id)
    };
    let a = leaf(&mut w, "甲")?;
    let b = leaf(&mut w, "乙")?;
    let c = leaf(&mut w, "丙")?;
    Transforms.reparent(&mut w, a, Some(outer))?;
    Transforms.reparent(&mut w, b, Some(outer))?;
    let config = Clip {
        enabled: true,
        shape: ClipVolume::new([Some(-2.), None, None], [Some(2.), None, None])?,
        filter: Default::default(),
    };
    let (clip, ()) =
        Transforms.create_clip(&mut w, "裁剪", Mat4::IDENTITY, config, |_, _| Ok(()))?;
    // 选区另存要按实际使用的槽位解析材质；夹具提供一个共享的白材质。
    w.insert_resource(Contents {
        enabled: true,
        items: vec![(0, "白".into(), Default::default())],
    });
    Ok(Fixture {
        doc: Document {
            world: w,
            render_asset: None,
            images: Default::default(),
        },
        outer,
        a,
        b,
        c,
        clip,
    })
}

fn apply(w: &mut World, edit: Edit) -> Result<()> {
    display::operation(w, edit).run(&Transforms, w, &mut |_, _| Ok((0, false)))?;
    Ok(())
}

fn orbit() -> Orbit {
    Orbit::fit(Vec3::ZERO, Vec3::ONE, 1.)
}

fn export(w: &mut World) -> Result<Export> {
    Export::capture(
        w,
        Contents {
            enabled: true,
            items: vec![(0, "白".into(), Default::default())],
        },
        true,
    )
}

fn named(w: &mut World, name: &str) -> Entity {
    Trees
        .get(w)
        .nodes
        .values()
        .find(|n| n.name.as_ref() == name)
        .unwrap_or_else(|| panic!("缺少节点 {name}"))
        .id
}

fn clip_boxes(w: &mut World) -> Vec<Entity> {
    w.query::<(Entity, &Node)>()
        .iter(w)
        .filter_map(|(id, _)| rayweft_view::transforms::clips::clip(w, id).map(|_| id))
        .collect()
}

#[test]
fn whole_scene_roundtrip_keeps_states_rules_clips_and_bindings() -> Result<()> {
    let dir = super::dir();
    for ext in ["usda", "usdz"] {
        let Fixture {
            mut doc,
            a,
            c,
            clip,
            ..
        } = fixture()?;
        let w = &mut doc.world;
        // 状态 0：甲隐藏、乙显式显示；裁剪选择改成只用一个框。
        apply(w, Edit::Set(vec![a], Rule::Hide))?;
        let b_node = named(w, "乙");
        apply(w, Edit::Set(vec![b_node], Rule::Show))?;
        let cam = orbit();
        Transforms.attach_camera(w, cam);
        Transforms.edit_camera(w, CameraEdit::Clips(ClipSet::only(w, vec![clip])?))?;
        ViewEdit::new(w).set_active(cam, 1.)?;
        ViewEdit::new(w).remember(cam, 1.)?;
        // 复制状态：活动视图改绑副本，当前在编辑的机位才跟随；第一张书签仍留在状态 0。
        apply(w, Edit::Duplicate("另一张".into()))?;
        // 副本继承源状态的规则与裁剪选择；这里改成与状态 0 明显不同的独立设置。
        apply(w, Edit::Set(vec![a], Rule::Inherit))?;
        Transforms.edit_camera(w, CameraEdit::Clips(ClipSet::default()))?;
        apply(w, Edit::Set(vec![c], Rule::Hide))?;
        ViewEdit::new(w).remember(cam, 1.)?;
        let before = display::list(w);
        assert_eq!(before.len(), 2);
        assert_eq!((before[0].id, before[0].users), (0, 1));
        assert_eq!((before[1].id, before[1].users), (1, 1));
        assert_eq!(display::current(w), 1);
        let path = dir.path().join(format!("显示状态.{ext}"));
        export(w)?.save(&path)?;
        let mut copy = Usd.open(&path)?;
        let w = &mut copy.world;
        let after = display::list(w);
        assert_eq!(after, before, "{ext}");
        assert_eq!(display::current(w), 1, "{ext}");
        // 当前状态 1：丙隐藏、甲可见；状态 0 的规则不能被覆盖。
        let c_node = named(w, "丙");
        assert_eq!(display::eye(w, c_node).local, Rule::Hide, "{ext}");
        assert!(display::hidden(w).contains(&c_node), "{ext}");
        let a_node = named(w, "甲");
        assert!(!display::hidden(w).contains(&a_node), "{ext}");
        // 机位绑定：第一张书签仍在状态 0，第二张跟随当前状态 1。
        let shots = Views::read(w).shots();
        assert_eq!(shots.len(), 2, "{ext}");
        assert_eq!(display::camera_state(w, shots[0].id), Some(0), "{ext}");
        assert_eq!(display::camera_state(w, shots[1].id), Some(1), "{ext}");
        // 切回状态 0：甲的隐藏、乙的显式显示与裁剪框选择一起恢复。
        apply(w, Edit::Switch(0))?;
        let a_node = named(w, "甲");
        let b_node = named(w, "乙");
        let c_node = named(w, "丙");
        assert_eq!(display::eye(w, a_node).local, Rule::Hide, "{ext}");
        assert_eq!(display::eye(w, b_node).local, Rule::Show, "{ext}");
        assert!(display::hidden(w).contains(&a_node), "{ext}");
        assert!(!display::hidden(w).contains(&c_node), "{ext}");
        let boxes = clip_boxes(w);
        assert_eq!(boxes.len(), 1, "{ext}");
        assert_eq!(
            Views::read(w).current_clips().ids(),
            Some([boxes[0]].as_slice()),
            "{ext}"
        );
        // 状态 1 仍是跟随场景（没有框限制），切换后不再被状态 0 的框影响。
        apply(w, Edit::Switch(1))?;
        assert!(Views::read(w).current_clips().ids().is_none(), "{ext}");
    }
    Ok(())
}

#[test]
fn append_merges_source_states_without_replacing_target_current() -> Result<()> {
    let dir = super::dir();
    // append 只接受带独立材质表的已导入文档：两边先各自存档再重开。
    let mut target = fixture()?;
    apply(&mut target.doc.world, Edit::Set(vec![target.a], Rule::Hide))?;
    let target_path = dir.path().join("追加目标.usda");
    export(&mut target.doc.world)?.save(&target_path)?;
    let mut target = Usd.open(&target_path)?;
    let target_a = named(&mut target.world, "甲");
    let target_b = named(&mut target.world, "乙");
    let mut source = fixture()?;
    apply(&mut source.doc.world, Edit::Set(vec![source.b], Rule::Hide))?;
    apply(&mut source.doc.world, Edit::Duplicate("来源".into()))?;
    apply(&mut source.doc.world, Edit::Set(vec![source.c], Rule::Hide))?;
    let cam = orbit();
    ViewEdit::new(&mut source.doc.world).remember(cam, 1.)?;
    let shot = Views::read(&source.doc.world).shots()[0].id;
    apply(
        &mut source.doc.world,
        Edit::Bind {
            camera: shot,
            state: 0,
        },
    )?;
    let source_path = dir.path().join("追加来源.usda");
    export(&mut source.doc.world)?.save(&source_path)?;
    let mut source = Usd.open(&source_path)?;
    let source_b = named(&mut source.world, "乙");
    let source_c = named(&mut source.world, "丙");
    let shot = Views::read(&source.world).shots()[0].id;
    let target_states = display::list(&target.world);
    let target_current = display::current(&target.world);
    let source_states = display::list(&source.world);
    let map = target.append(source)?;
    let w = &mut target.world;
    assert_eq!(display::current(w), target_current, "目标当前状态被替换");
    let merged = display::list(w);
    assert_eq!(merged.len(), target_states.len() + source_states.len());
    // 目标原有状态与规则原样保留。
    assert_eq!(merged[0], target_states[0]);
    assert_eq!(display::eye(w, target_a).local, Rule::Hide);
    // 来源状态得到新编号：名称保留，编号不与目标冲突。
    let fresh = merged[target_states.len()..].to_vec();
    assert!(
        fresh
            .iter()
            .all(|s| target_states.iter().all(|t| t.id != s.id))
    );
    assert_eq!(
        fresh.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        source_states
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
    );
    // 来源机位绑定跟随新状态；规则实体重键到新文档。
    let shot = map[&shot];
    let bound = display::camera_state(w, shot).expect("来源机位绑定");
    assert_eq!(bound, fresh[0].id);
    assert_eq!(fresh[0].users, 1);
    apply(w, Edit::Switch(bound))?;
    assert_eq!(display::eye(w, map[&source_b]).local, Rule::Hide);
    assert!(!display::hidden(w).contains(&target_b));
    let other = fresh[1].id;
    apply(w, Edit::Switch(other))?;
    assert!(display::hidden(w).contains(&map[&source_c]));
    Ok(())
}

#[test]
fn selection_save_bakes_inherited_hidden_roots_only() -> Result<()> {
    let dir = super::dir();
    let Fixture {
        mut doc,
        outer,
        a,
        c,
        ..
    } = fixture()?;
    apply(&mut doc.world, Edit::Set(vec![outer], Rule::Hide))?;
    // 甲自己的规则是继承；脱离父链后必须固化为隐藏。
    let hidden_root = dir.path().join("继承固化.usda");
    doc.export_selection(&[a])?.save(&hidden_root)?;
    let mut copy = Usd.open(&hidden_root)?;
    let node = named(&mut copy.world, "甲");
    assert_eq!(display::eye(&copy.world, node).local, Rule::Hide);
    assert!(display::hidden(&copy.world).contains(&node));
    // 显式隐藏的组合保留规则，子项仍按父链隐藏。
    let group = dir.path().join("组合隐藏.usdz");
    doc.export_selection(&[outer])?.save(&group)?;
    let mut copy = Usd.open(&group)?;
    let root = named(&mut copy.world, "组合");
    assert_eq!(display::eye(&copy.world, root).local, Rule::Hide);
    let child = named(&mut copy.world, "乙");
    assert!(display::hidden(&copy.world).contains(&child));
    // 可见的根不需要固化：仍是继承且默认可见。
    let visible = dir.path().join("可见根.usda");
    doc.export_selection(&[c])?.save(&visible)?;
    let mut copy = Usd.open(&visible)?;
    let node = named(&mut copy.world, "丙");
    assert_eq!(display::eye(&copy.world, node).local, Rule::Inherit);
    assert!(display::hidden(&copy.world).is_empty());
    Ok(())
}

/// 模拟旧档：删掉显示状态作用域与机位绑定属性，保留旧版机位自己的裁剪字段。
fn strip_display(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for line in text.lines() {
        if depth == 0 && line.trim_start().starts_with("def Scope \"Display\" {") {
            depth = 1;
            continue;
        }
        if depth > 0 {
            depth += line.matches('{').count();
            depth -= line.matches('}').count();
            continue;
        }
        if line.contains("rayweft:displayState") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    assert_eq!(depth, 0, "Display 作用域括号不平衡");
    out
}

#[test]
fn legacy_files_migrate_each_camera_to_an_independent_state() -> Result<()> {
    let dir = super::dir();
    let Fixture { mut doc, clip, .. } = fixture()?;
    let w = &mut doc.world;
    let cam = orbit();
    Transforms.attach_camera(w, cam);
    Transforms.edit_camera(w, CameraEdit::Clips(ClipSet::only(w, vec![clip])?))?;
    ViewEdit::new(w).set_active(cam, 1.)?;
    ViewEdit::new(w).remember(cam, 1.)?;
    Transforms.edit_camera(w, CameraEdit::Clips(ClipSet::empty(w)))?;
    ViewEdit::new(w).remember(cam, 1.)?;
    let path = dir.path().join("新档.usda");
    export(w)?.save(&path)?;
    let text = fs::read_to_string(&path)?;
    assert!(
        text.contains("def Scope \"Display\""),
        "新档应写出显示状态作用域"
    );
    assert_eq!(
        text.matches("rayweft:displayState").count(),
        3,
        "Active 与两张书签各一条绑定"
    );
    let legacy = dir.path().join("旧档.usda");
    fs::write(&legacy, strip_display(&text))?;
    let mut copy = Usd.open(&legacy)?;
    let w = &mut copy.world;
    let states = display::list(w);
    assert_eq!(states.len(), 3, "活动视图与两张旧书签各得一个状态");
    // 旧档没有显隐覆盖：默认全显示。
    assert!(display::hidden(w).is_empty());
    let (shot_ids, shot_clips) = {
        let views = Views::read(w);
        let shots = views.shots();
        let ids: Vec<Entity> = shots.iter().map(|s| s.id).collect();
        let clips: Vec<Option<Vec<Entity>>> = shots
            .iter()
            .map(|s| s.lens.clips().ids().map(<[Entity]>::to_vec))
            .collect();
        (ids, clips)
    };
    assert_eq!(shot_ids.len(), 2);
    let bound: HashSet<u64> = shot_ids
        .iter()
        .map(|id| display::camera_state(w, *id).expect("旧机位应有独立状态"))
        .collect();
    assert_eq!(bound.len(), 2, "旧机位不得共享状态");
    assert!(
        !bound.contains(&display::current(w)),
        "当前状态属于活动视图"
    );
    // 三种旧裁剪选择原样迁移：活动视图明确无框、书签一指定框、书签二明确无框。
    let none: &[Entity] = &[];
    assert_eq!(Views::read(w).current_clips().ids(), Some(none));
    let boxes = clip_boxes(w);
    assert_eq!(boxes.len(), 1);
    assert_eq!(shot_clips[0].as_deref(), Some([boxes[0]].as_slice()));
    assert_eq!(shot_clips[1].as_deref(), Some(none));
    Ok(())
}
