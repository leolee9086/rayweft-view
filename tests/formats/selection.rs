//! 不读外部素材。用非连续槽位和同名实例区分“选了哪个节点”与“共享了什么”。
use anyhow::Result;
use bevy_ecs::prelude::{Entity, World};
use glam::{Mat4, Quat, Vec3};
use rayweft_material_api::Recipe;
use rayweft_view::{
    archive::{Contents, Export, Usd, load_material},
    camera::Orbit,
    clipping::ClipVolume,
    hierarchy::Trees,
    import::ModelFormat,
    scene::{Document, Geometry, Node, Primitive},
    transforms::{Transforms, clips::Clip},
};
use std::{fs, sync::Arc};

fn approved(path: &std::path::Path) -> Result<rayweft_output::Target> {
    let rayweft_output::Selection::Ready(mut targets) =
        rayweft_output::Target::select(vec![path.to_owned()], |conflicts| {
            assert_eq!(conflicts, [path]);
            Ok(rayweft_output::Decision::Replace)
        })?
    else {
        anyhow::bail!("没有目标")
    };
    Ok(targets.remove(0))
}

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

fn recipe(color: u8) -> Recipe {
    let mut r = Recipe::default();
    r.settings.rough = f32::from(color) / 255.;
    r.maps[0] = Some(Arc::new(image::RgbaImage::from_pixel(
        3,
        2,
        image::Rgba([color, 0, 0, 255]),
    )));
    r.height_map = r.maps[0].clone();
    r.settings.height_map = true;
    r.settings.height = 0.015;
    r
}

struct Fixture {
    doc: Document,
    assembly: Entity,
    first: Entity,
    second: Entity,
    empty: Entity,
    facility: Entity,
}

fn fixture() -> Result<Fixture> {
    let mut w = World::new();
    let outer = Transforms.group(&mut w, None, "未选祖先")?;
    let assembly = Transforms.group(&mut w, Some(outer), "组合")?;
    let first = Transforms.group(&mut w, Some(assembly), "同名")?;
    let empty = Transforms.group(&mut w, Some(assembly), "空组")?;
    let second = Transforms.group(&mut w, Some(outer), "同名")?;
    let omitted = Transforms.group(&mut w, Some(outer), "同名")?;
    let extra = Transforms.group(&mut w, Some(outer), "未选实例")?;
    let shared = mesh(37);
    for id in [first, second, omitted] {
        w.entity_mut(id).insert(shared.clone());
    }
    w.entity_mut(extra).insert(mesh(5));
    w.insert_resource(Contents {
        enabled: true,
        items: vec![
            (5, "外部材质".into(), recipe(51)),
            (37, "选区材质".into(), recipe(204)),
        ],
    });
    let config = Clip {
        enabled: true,
        shape: ClipVolume::new([Some(-2.), None, None], [Some(2.), None, None])?,
        filter: Default::default(),
    };
    let (facility, ()) =
        Transforms.create_clip(&mut w, "局部裁剪", Mat4::IDENTITY, config, |_, _| Ok(()))?;
    Transforms.reparent(&mut w, facility, Some(assembly))?;
    // 先旋转组合再从非均匀缩放的祖先传播，断开处的仿射矩阵不能拆成简单 TRS。
    for (id, pose) in [
        (first, Mat4::from_translation(Vec3::Y)),
        (second, Mat4::from_translation(Vec3::X * 3.)),
        (assembly, Mat4::from_rotation_z(0.46)),
        (
            outer,
            Mat4::from_scale_rotation_translation(
                Vec3::new(-2., 3., 0.5),
                Quat::from_rotation_y(0.27),
                Vec3::new(8., 3., -5.),
            ),
        ),
    ] {
        Transforms.world_batch(&mut w, &[id], pose, |_, _| Ok(()))?;
    }
    let mut doc = Document {
        world: w,
        render_asset: None,
        images: Default::default(),
    };
    let orbit = Orbit::fit(Vec3::ZERO, Vec3::ONE, 1.);
    doc.views_mut().remember(orbit, 1.)?;
    doc.views_mut().set_active(orbit, 1.)?;
    Ok(Fixture {
        doc,
        assembly,
        first,
        second,
        empty,
        facility,
    })
}

fn pose(doc: &Document, id: Entity) -> Mat4 {
    doc.world.get::<Node>(id).unwrap().global
}

#[test]
fn reordered_siblings_survive_full_and_selection_usd_roundtrips() -> Result<()> {
    use rayweft_view::transforms::organize::{DropAt, relocate};
    let Fixture {
        mut doc,
        assembly,
        second,
        ..
    } = fixture()?;
    let w = &mut doc.world;
    let outer = w.get::<Node>(assembly).unwrap().parent.unwrap();
    Transforms.rename(w, second, "改到最前")?;
    let index = w.get::<Node>(second).unwrap().source_index;
    relocate(w, &[second], DropAt::Before(assembly))
        .run(&Transforms, w, &mut |_, _| Ok((0, false)))?;
    assert_eq!(w.get::<Node>(second).unwrap().source_index, index);
    assert_eq!(Trees.get(w).nodes[&outer].children[0], second);
    let dir = super::dir();
    for (name, snapshot) in [
        ("树顺序.usdz", doc.export_snapshot(None)?),
        ("选区顺序.usda", doc.export_selection(&[assembly, second])?),
    ] {
        let path = dir.path().join(name);
        snapshot.save(&path)?;
        let mut copy = Usd.open(&path)?;
        let tree = Trees.get(&mut copy.world);
        let id = tree
            .nodes
            .values()
            .find(|n| n.name.as_ref() == "改到最前")
            .expect("重开的节点")
            .id;
        let parent = tree.nodes[&id].parent.expect("共同父级");
        let children = &tree.nodes[&parent].children;
        assert_eq!(children[0], id, "{name}");
        assert_eq!(tree.nodes[&children[1]].name.as_ref(), "组合", "{name}");
    }
    Ok(())
}

#[test]
fn selection_snapshot_preserves_hierarchy_world_basis_and_shared_mesh() -> Result<()> {
    let Fixture {
        mut doc,
        assembly,
        first,
        second,
        ..
    } = fixture()?;
    let expected = [pose(&doc, first), pose(&doc, second)];
    let basis = pose(&doc, assembly);
    let local = doc.world.get::<Node>(first).unwrap().local;
    let all = doc.export_snapshot(None)?.summary();
    assert_eq!(all["instances"], 4);
    assert_eq!(all["clip_volumes"], 1);
    assert_eq!(all["textures"], 2);
    let frozen = doc.export_selection(&[first, second, assembly, first])?;
    assert_eq!(doc.export_snapshot(None)?.summary(), all);
    let report = frozen.summary();
    assert_eq!(report["nodes"], 3);
    assert_eq!(report["instances"], 2);
    assert_eq!(report["meshes"], 1);
    assert_eq!(report["clip_volumes"], 0);
    assert_eq!(report["materials"], 1);
    assert_eq!(report["textures"], 1);
    // 两版使用不同贴图。覆盖后分别重开，保证旧目录仍有效且新文件没有串用旧资源。
    doc.world.resource_mut::<Contents>().items[1].2 = recipe(51);
    let prior = doc.export_selection(&[assembly])?;
    // 冻结后挪动、再关闭原文档，晚到的写盘任务仍须得到点击时的结果。
    Transforms.world_batch(
        &mut doc.world,
        &[assembly],
        Mat4::from_translation(Vec3::Z),
        |_, _| Ok(()),
    )?;
    assert_ne!(pose(&doc, first), expected[0]);
    drop(doc);
    for ext in ["usda", "usd", "usdc", "usdz"] {
        let dir = super::dir();
        let path = dir.path().join(format!("组合另存.{ext}"));
        prior.save(&path)?;
        let before = fs::read(&path)?;
        assert!(frozen.save(&path).is_err());
        assert_eq!(before, fs::read(&path)?);
        frozen.publish(&approved(&path)?)?;
        let mut copy = Usd.open(&path)?;
        assert!(copy.views().active().is_none() && copy.views().shots().is_empty());
        let w = &mut copy.world;
        let tree = Trees.get(w);
        let groups = tree.search(None, "组合");
        assert_eq!(groups.len(), 1);
        assert_eq!(tree.search(None, "同名").len(), 2);
        for omitted in ["未选祖先", "局部裁剪", "空组", "未选实例"] {
            assert!(tree.search(None, omitted).is_empty());
        }
        let group = groups[0];
        assert!(
            w.get::<Node>(group)
                .unwrap()
                .global
                .abs_diff_eq(basis, 1e-5)
        );
        let nodes: Vec<_> = w.query::<(&Node, &Geometry)>().iter(w).collect();
        assert_eq!(nodes.len(), 2);
        assert!(Arc::ptr_eq(&nodes[0].1.0, &nodes[1].1.0));
        for matrix in expected {
            assert!(
                nodes
                    .iter()
                    .any(|(n, _)| n.global.abs_diff_eq(matrix, 1e-5))
            );
        }
        let child = nodes
            .iter()
            .find(|(n, _)| n.parent == Some(group))
            .unwrap()
            .0;
        assert!(child.local.abs_diff_eq(local, 1e-5));
        let items = &w.resource::<Contents>().items;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].1, "选区材质");
        assert_eq!(items[0].2.maps, recipe(204).maps);
        assert_eq!(items[0].2.height_map, recipe(204).height_map);
        assert_eq!(items[0].2.settings, recipe(204).settings);
        assert_eq!(copy.extract()?.triangles, 2);
        // 单文件包始终只有一个文件。外置格式则保留两套各含一张贴图的目录。
        let entries = fs::read_dir(dir.path())?.collect::<std::io::Result<Vec<_>>>()?;
        let folders = if ext == "usdz" { 0 } else { 2 };
        assert_eq!(entries.len(), folders + 1);
        for entry in entries {
            if entry.path() != path {
                assert_eq!(fs::read_dir(entry.path())?.count(), 1);
            }
        }
        let old = dir.path().join(format!("原稿.{ext}"));
        fs::write(&old, before)?;
        let original = Usd.open(&old)?;
        let old_items = &original.world.resource::<Contents>().items;
        assert_eq!(old_items.len(), 1);
        assert_eq!(old_items[0].2.maps, recipe(51).maps);
        assert_eq!(old_items[0].2.height_map, recipe(51).height_map);
        assert_eq!(old_items[0].2.settings, recipe(51).settings);
    }
    Ok(())
}

#[test]
fn selection_rejects_stale_empty_and_transient_targets() -> Result<()> {
    let Fixture {
        mut doc,
        first,
        assembly,
        empty,
        facility,
        ..
    } = fixture()?;
    for invalid in [
        &[][..],
        &[empty],
        &[first, empty],
        &[first, facility],
        &[assembly, empty],
        &[assembly, facility],
    ] {
        assert!(doc.export_selection(invalid).is_err());
    }
    Transforms.begin(&mut doc.world, first)?;
    assert!(doc.export_selection(&[first]).is_err());
    Transforms.cancel(&mut doc.world)?;
    assert_eq!(doc.export_selection(&[first])?.summary()["nodes"], 1);
    Transforms.delete_branch(&mut doc.world, empty, |_, _| Ok(()))?;
    assert!(doc.export_selection(&[first, empty]).is_err());
    let dir = super::dir();
    let path = dir.path().join("第二行.mtlx");
    assert_eq!(doc.material_names()?, ["外部材质", "选区材质"]);
    assert!(doc.export_snapshot(Some(2)).is_err());
    assert!(doc.export_selection(&[first])?.save(&path).is_err());
    assert!(!path.exists());
    doc.export_snapshot(Some(0))?.save(&path)?;
    let first = load_material(&path)?;
    assert_ne!(first.maps, recipe(204).maps);
    let prior = fs::read(&path)?;
    let export = doc.export_snapshot(Some(1))?;
    let target = approved(&path)?;
    export.publish(&target)?;
    let count = dir.path().read_dir()?.count();
    assert!(export.publish(&target).is_err());
    assert_eq!(count, dir.path().read_dir()?.count());
    let original = dir.path().join("旧材质.mtlx");
    fs::write(&original, prior)?;
    assert_eq!(load_material(&original)?.maps, first.maps);
    let material = load_material(&path)?;
    assert_eq!(material.settings, recipe(204).settings);
    assert_eq!(material.maps, recipe(204).maps);
    Ok(())
}

#[test]
fn bound_box_is_one_history_entry_and_keeps_only_fitted_instances_on_reopen() -> Result<()> {
    use rayweft_view::transforms::{clip_edit::fit_bound, clips::clip, operation::Target};
    let Fixture {
        mut doc,
        assembly,
        first,
        second,
        empty,
        ..
    } = fixture()?;
    let w = &mut doc.world;
    let target = |id| Target::Local(w.id(), id);
    let op = fit_bound("空组".into(), vec![target(empty)]);
    let request = fit_bound(
        "选区框".into(),
        vec![target(assembly), target(first), target(second)],
    );
    assert!(
        op.execute(&Transforms, w, &mut |_, _| panic!("空组不能建框"))
            .is_err()
    );
    let id = request
        .execute(&Transforms, w, &mut |_, _| Ok((1, false)))?
        .created
        .unwrap();
    let expected = [first, second].map(|e| w.get::<Node>(e).unwrap().global);
    let included = [first, second].into();
    assert_eq!(
        clip(w, id).unwrap().filter.include.as_ref(),
        Some(&included)
    );
    Transforms.replay_with(w, false, |_, _| Ok((1, false)))?;
    assert!(w.get::<Node>(id).is_none());
    Transforms.replay_with(w, true, |_, _| Ok((1, false)))?;
    assert_eq!(
        clip(w, id).unwrap().filter.include.as_ref(),
        Some(&included)
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("绑定重开.usdz");
    doc.export_snapshot(None)?.publish(&approved(&path)?)?;
    let mut reopened = Usd.open(&path)?;
    let w = &mut reopened.world;
    let id = Trees.get(w).search(None, "选区框")[0];
    let members = clip(w, id).unwrap().filter.include.as_ref().unwrap();
    assert_eq!(members.len(), 2);
    for m in expected {
        assert!(
            members
                .iter()
                .any(|&e| w.get::<Node>(e).unwrap().global.abs_diff_eq(m, 1e-5))
        );
    }
    Ok(())
}

fn saved_limit(path: &std::path::Path) -> Result<f32> {
    let mut doc = Usd.open(path)?;
    let w = &mut doc.world;
    let limits: Vec<_> = w
        .query::<Entity>()
        .iter(w)
        .filter_map(|id| rayweft_view::transforms::clips::clip(w, id))
        .filter_map(|c| c.shape.bounds().1[0])
        .collect();
    assert_eq!(limits.len(), 1);
    Ok(limits[0])
}

#[tokio::test]
async fn cancelled_box_drag_never_enters_model_archive() -> Result<(), cordis::BoxError> {
    use cordis::{Context, PreparedPlugin};
    use rayweft_view::{
        gizmos::{BoundaryStart, GizmoPlugin, Gizmos, markers::BoxMarker},
        transforms::{
            TransformPlugin,
            clips::{Grip, clip},
        },
    };
    let Fixture {
        mut doc,
        first,
        facility,
        ..
    } = fixture()?;
    let ctx = Context::new();
    let _transforms = ctx
        .spawn(PreparedPlugin::from_input(TransformPlugin, ()))
        .await?;
    let _gizmos = ctx
        .spawn(PreparedPlugin::from_input(GizmoPlugin, ()))
        .await?;
    let gizmos = ctx.try_service::<Gizmos>()?;
    let dir = super::dir();
    let path = dir.path().join("裁剪框.usdz");
    let frozen = doc.export_snapshot(None)?;
    frozen.save(&path)?;
    let original = fs::read(&path)?;
    let shape = clip(&doc.world, facility).unwrap().shape;
    let transform = pose(&doc, facility);
    let start = BoundaryStart {
        world: doc.world.id(),
        marker: BoxMarker {
            entity: facility,
            transform,
            shape,
            selected: true,
            rgb: [255; 3],
        },
        grip: Grip::new(shape, [1, 0, 0]).unwrap(),
        anchor: transform.transform_point3(Vec3::X * 2.).to_array(),
    };
    let sample = |doc: &mut Document, finish| {
        gizmos.sample(
            &mut doc.world,
            None,
            Some([-0.5, 0., 0.]),
            finish,
            |_, _| Ok(()),
        )
    };
    let limit = |doc: &Document| clip(&doc.world, facility).unwrap().shape.bounds().1[0].unwrap();
    gizmos.begin_boundary(&mut doc.world, start)?;
    sample(&mut doc, None)?;
    assert_eq!(limit(&doc), 1.5);
    assert!(doc.export_selection(&[first]).is_err());
    // 即使目的地明确同意覆盖，也不能把可取消的边界预览交给归档。
    let target = approved(&path)?;
    let attempt = doc.export_snapshot(None).and_then(|s| s.publish(&target));
    sample(&mut doc, Some(false))?;
    assert_eq!(limit(&doc), 2.);
    assert_eq!(
        saved_limit(&path)?,
        limit(&doc),
        "已取消的临时边界进入了归档"
    );
    assert!(attempt.is_err());
    assert_eq!(fs::read(&path)?, original);
    gizmos.begin_boundary(&mut doc.world, start)?;
    sample(&mut doc, Some(true))?;
    doc.export_snapshot(None)?.publish(&approved(&path)?)?;
    assert_eq!(saved_limit(&path)?, 1.5);
    for (redo, expected) in [(false, 2.), (true, 1.5)] {
        Transforms.replay_with(&mut doc.world, redo, |_, _| Ok(()))?;
        assert_eq!(limit(&doc), expected);
        doc.export_snapshot(None)?.publish(&approved(&path)?)?;
        assert_eq!(saved_limit(&path)?, expected);
    }
    Ok(())
}

#[test]
fn whole_and_selected_model_agree_during_parent_preview() -> Result<()> {
    let Fixture {
        mut doc,
        assembly,
        first,
        ..
    } = fixture()?;
    let before = pose(&doc, first);
    Transforms.begin(&mut doc.world, assembly)?;
    Transforms.translate_to(&mut doc.world, Vec3::X)?;
    assert_ne!(pose(&doc, first), before);
    assert!(doc.export_selection(&[first]).is_err());
    assert!(
        doc.export_snapshot(None).is_err(),
        "整场接收了尚未提交的父节点变换"
    );
    Transforms.cancel(&mut doc.world)?;
    assert_eq!(pose(&doc, first), before);
    assert!(doc.export_snapshot(None).is_ok());
    Ok(())
}

#[test]
fn model_capture_rejects_group_drag_but_allows_independent_saves() -> Result<()> {
    let Fixture {
        mut doc,
        assembly,
        first,
        second,
        ..
    } = fixture()?;
    let dir = super::dir();
    let original = dir.path().join("拖动前.usdz");
    let material = dir.path().join("拖动中.mtlx");
    let frozen = doc.export_snapshot(None)?;
    let before = pose(&doc, assembly);
    let ids = [assembly, first, second];
    Transforms.begin_world(&mut doc.world, &ids)?;
    Transforms.preview_world(&mut doc.world, Mat4::from_translation(Vec3::Z), |_, _| {
        Ok(())
    })?;
    assert_ne!(pose(&doc, assembly), before);
    let contents = doc.world.resource::<Contents>().clone();
    assert!(Export::capture(&mut doc.world, contents.clone(), true).is_err());
    assert!(doc.export_snapshot(None).is_err());
    assert!(doc.export_selection(&ids).is_err());

    // 后台拿到的是拖动前的独立快照。单材质只需要配方，两者都不依赖预览姿态。
    frozen.save(&original)?;
    let mut copy = Usd.open(&original)?;
    let groups = Trees.get(&mut copy.world).search(None, "组合");
    assert_eq!(groups.len(), 1);
    assert!(pose(&copy, groups[0]).abs_diff_eq(before, 1e-5));
    doc.export_snapshot(Some(1))?.save(&material)?;
    let loaded = load_material(&material)?;
    assert_eq!(loaded.settings, recipe(204).settings);
    assert_eq!(loaded.maps, recipe(204).maps);

    Transforms.finish_world(&mut doc.world, true)?;
    assert_eq!(
        Export::capture(&mut doc.world, contents, true)?.summary(),
        doc.export_snapshot(None)?.summary()
    );
    assert_eq!(doc.export_selection(&ids)?.summary()["instances"], 2);
    Ok(())
}

#[tokio::test]
async fn model_exports_refuse_animation_until_stop() -> Result<(), cordis::BoxError> {
    use cordis::{Context, PreparedPlugin};
    use rayweft_view::{
        animation::Oscillation,
        transforms::{
            TransformPlugin,
            modifiers::{Modifiers, Transport},
        },
    };
    let Fixture {
        mut doc,
        assembly,
        first,
        ..
    } = fixture()?;
    let ctx = Context::new();
    let _service = ctx
        .spawn(PreparedPlugin::from_input(TransformPlugin, ()))
        .await?;
    let _oscillation = ctx
        .spawn(PreparedPlugin::from_input(Oscillation, ()))
        .await?;
    let api = ctx.try_service::<Modifiers>()?;
    api.configure(&mut doc.world, assembly, api.specs()[0].defaults())?;
    api.transport(&mut doc.world, Transport::Seek { seconds: 0.4 }, |_, _| {
        Ok(())
    })?;
    assert!(doc.export_selection(&[first]).is_err());
    assert!(doc.export_snapshot(None).is_err(), "整场接收了动画预览");
    api.transport(&mut doc.world, Transport::Stop, |_, _| Ok(()))?;
    assert!(doc.export_selection(&[first]).is_ok());
    assert!(doc.export_snapshot(None).is_ok());
    Ok(())
}
