//! 不读外部素材。用非连续槽位和同名实例区分“选了哪个节点”与“共享了什么”。
use anyhow::Result;
use bevy_ecs::prelude::{Entity, World};
use glam::{Mat4, Quat, Vec3};
use rayweft_material_api::Recipe;
use rayweft_view::{
    archive::{Contents, Usd, load_material},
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

#[tokio::test]
async fn selection_refuses_animation_until_stop() -> Result<(), cordis::BoxError> {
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
    api.transport(&mut doc.world, Transport::Stop, |_, _| Ok(()))?;
    assert!(doc.export_selection(&[first]).is_ok());
    Ok(())
}
