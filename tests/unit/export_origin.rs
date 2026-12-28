//! 选区另存的摆放原点：只平移导出副本，源文档和共享网格不动。
use super::*;
use crate::{camera::Orbit, hierarchy::Trees, import::ModelFormat, transforms::Transforms};
use glam::{Mat4, Quat, Vec3};
use rayweft_material_api::Recipe;

fn cuboid(slot: usize) -> Geometry {
    Geometry(
        vec![Primitive {
            positions: vec![
                [0., 0., 0.],
                [2., 0., 0.],
                [2., 1., 0.],
                [0., 1., 0.],
                [0., 0., 3.],
                [2., 0., 3.],
                [2., 1., 3.],
                [0., 1., 3.],
            ],
            indices: vec![
                0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 1, 5, 6, 1, 6, 2, 2, 6, 7, 2,
                7, 3, 3, 7, 4, 3, 4, 0,
            ],
            normals: vec![],
            uv: vec![],
            image: None,
            color: [1.; 4],
            material: Some(slot),
        }]
        .into(),
    )
}

fn recipe(rough: f32) -> Recipe {
    let mut r = Recipe::default();
    r.settings.rough = rough;
    r.maps[0] = Some(Arc::new(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([200, 120, 60, 255]),
    )));
    r
}

struct Fixture {
    doc: Document,
    root: Entity,
    first: Entity,
    second: Entity,
    third: Entity,
    empty: Entity,
}

fn fixture() -> Result<Fixture> {
    let mut w = World::new();
    let root = Transforms.group(&mut w, None, "选区根")?;
    let first = Transforms.group(&mut w, Some(root), "茶盘")?;
    let second = Transforms.group(&mut w, Some(root), "桌脚")?;
    let third = Transforms.group(&mut w, Some(root), "另一茶盘")?;
    let empty = Transforms.group(&mut w, Some(root), "空组")?;
    let tray = cuboid(7);
    w.entity_mut(first).insert(tray.clone());
    w.entity_mut(third).insert(tray);
    w.entity_mut(second).insert(cuboid(9));
    w.insert_resource(Contents {
        enabled: true,
        items: vec![
            (7, "托盘".into(), recipe(0.2)),
            (9, "桌脚".into(), recipe(0.6)),
        ],
    });
    for (id, pose) in [
        (root, Mat4::from_translation(Vec3::new(1., -2., 0.5))),
        (
            first,
            Mat4::from_scale_rotation_translation(
                Vec3::new(2., 1., 0.5),
                Quat::from_rotation_y(0.6),
                Vec3::new(10., 2., -4.),
            ),
        ),
        (
            second,
            Mat4::from_scale_rotation_translation(
                Vec3::new(1., 1.5, 1.),
                Quat::from_rotation_z(0.35),
                Vec3::new(-3., 5., 7.),
            ),
        ),
        (
            third,
            Mat4::from_scale_rotation_translation(
                Vec3::new(1.5, 0.8, 2.),
                Quat::from_rotation_x(0.3) * Quat::from_rotation_y(0.5),
                Vec3::new(4., 1., -1.),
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
        root,
        first,
        second,
        third,
        empty,
    })
}

fn world_bounds(doc: &Document, ids: &[Entity]) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for &id in ids {
        let Some(g) = doc.world.get::<Geometry>(id) else {
            continue;
        };
        let m = doc.world.get::<Node>(id).unwrap().global;
        for p in g.0.iter().flat_map(|p| &p.positions) {
            let v = m.transform_point3(Vec3::from(*p));
            min = min.min(v);
            max = max.max(v);
        }
    }
    (min, max)
}

fn close(actual: [f32; 3], expected: [f32; 3], tol: f32) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() <= tol),
        "{actual:?} != {expected:?}"
    );
}

fn json_point(value: &serde_json::Value) -> [f32; 3] {
    let a = value.as_array().expect("坐标数组");
    assert_eq!(a.len(), 3);
    [
        a[0].as_f64().unwrap() as f32,
        a[1].as_f64().unwrap() as f32,
        a[2].as_f64().unwrap() as f32,
    ]
}

#[test]
fn selection_origin_wire_contract_rejects_unknown_fields() -> Result<()> {
    assert_eq!(SelectionOrigin::default(), SelectionOrigin::World);
    assert_eq!(SelectionOrigin::World.mode(), "world");
    assert_eq!(SelectionOrigin::BottomCenter.mode(), "bottom_center");
    assert_eq!(SelectionOrigin::TopCenter.mode(), "top_center");
    assert_eq!(
        serde_json::to_value(SelectionOrigin::World)?,
        serde_json::json!({"mode": "world"})
    );
    assert_eq!(
        serde_json::to_value(SelectionOrigin::BottomCenter)?,
        serde_json::json!({"mode": "bottom_center"})
    );
    assert_eq!(
        serde_json::to_value(SelectionOrigin::TopCenter)?,
        serde_json::json!({"mode": "top_center"})
    );
    let custom = SelectionOrigin::Custom {
        point: [1.5, -2., 0.25],
    };
    assert_eq!(custom.mode(), "custom");
    let wire = serde_json::to_value(custom)?;
    assert_eq!(
        wire,
        serde_json::json!({"mode": "custom", "point": [1.5, -2., 0.25]})
    );
    assert_eq!(serde_json::from_value::<SelectionOrigin>(wire)?, custom);
    for bad in [
        r#"{"mode":"bottom-center"}"#,
        r#"{"mode":"world","point":[1,2,3]}"#,
        r#"{"mode":"bottom_center","extra":1}"#,
        r#"{"mode":"top_center","point":[1,2,3]}"#,
        r#"{"mode":"custom"}"#,
        r#"{"mode":"custom","point":[1,2,3],"extra":1}"#,
        r#"{"mode":"custom","point":[1,2]}"#,
        r#"{"mode":"custom","point":[1,2,NaN]}"#,
        r#"{}"#,
    ] {
        assert!(
            serde_json::from_str::<SelectionOrigin>(bad).is_err(),
            "{bad}"
        );
    }
    Ok(())
}

#[test]
fn selection_anchor_uses_actual_geometry_without_building_materials() -> Result<()> {
    let Fixture {
        mut doc,
        root,
        first,
        second,
        third,
        empty,
    } = fixture()?;
    let ids = [first, second, third];
    let (min, max) = world_bounds(&doc, &ids);
    let center = (min + max) * 0.5;
    let bottom = [center.x, min.y, center.z];
    let top = [center.x, max.y, center.z];
    close(
        doc.selection_anchor(&ids, SelectionOrigin::World)?,
        [0.; 3],
        0.,
    );
    close(
        doc.selection_anchor(&ids, SelectionOrigin::BottomCenter)?,
        bottom,
        1e-5,
    );
    close(
        doc.selection_anchor(&ids, SelectionOrigin::TopCenter)?,
        top,
        1e-5,
    );
    let point = [1.25, -3.5, 2.0];
    close(
        doc.selection_anchor(&ids, SelectionOrigin::Custom { point })?,
        point,
        0.,
    );
    // 根与后代重叠只算一次；只读几何不需要材质表。
    doc.world.remove_resource::<Contents>();
    close(
        doc.selection_anchor(&[root, first], SelectionOrigin::BottomCenter)?,
        bottom,
        1e-5,
    );
    assert!(doc.selection_anchor(&[], SelectionOrigin::World).is_err());
    assert!(
        doc.selection_anchor(&[first, empty], SelectionOrigin::World)
            .is_err()
    );
    assert!(
        doc.selection_anchor(
            &ids,
            SelectionOrigin::Custom {
                point: [f32::NAN, 0., 0.]
            }
        )
        .is_err()
    );
    // 拖动预览期间按当前姿态实时更新，但导出仍拒绝未提交的位姿。
    let before = doc.selection_anchor(&[root], SelectionOrigin::BottomCenter)?;
    Transforms.begin(&mut doc.world, root)?;
    Transforms.translate_to(&mut doc.world, Vec3::new(0., 3., 0.))?;
    let during = doc.selection_anchor(&[root], SelectionOrigin::BottomCenter)?;
    let (min, max) = world_bounds(&doc, &ids);
    let center = (min + max) * 0.5;
    close(during, [center.x, min.y, center.z], 1e-5);
    assert_ne!(during, before);
    assert!(
        doc.export_selection_at(&[root], SelectionOrigin::BottomCenter)
            .is_err()
    );
    Transforms.cancel(&mut doc.world)?;
    Ok(())
}

#[test]
fn selection_export_translates_only_the_copy_and_reports_origin() -> Result<()> {
    let Fixture {
        mut doc,
        root,
        first,
        second,
        third,
        ..
    } = fixture()?;
    let ids = [root, first];
    let (min, max) = world_bounds(&doc, &[first, second, third]);
    let center = (min + max) * 0.5;
    let point = [center.x, min.y, center.z];
    let offset = point.map(|v| -v);
    let expected: Vec<(&str, Mat4)> = ["选区根", "茶盘", "桌脚", "另一茶盘"]
        .into_iter()
        .map(|name| {
            let id = match name {
                "选区根" => root,
                "茶盘" => first,
                "桌脚" => second,
                _ => third,
            };
            (name, doc.world.get::<Node>(id).unwrap().global)
        })
        .collect();
    let positions = doc.world.get::<Geometry>(first).unwrap().0[0]
        .positions
        .clone();
    let export = doc.export_selection_at(&ids, SelectionOrigin::BottomCenter)?;
    let report = export.summary();
    assert_eq!(report["nodes"], 4);
    assert_eq!(report["instances"], 3);
    assert_eq!(report["meshes"], 2);
    assert_eq!(report["materials"], 2);
    assert_eq!(report["textures"], 2);
    assert_eq!(report["origin"]["mode"], "bottom_center");
    close(json_point(&report["origin"]["point"]), point, 1e-5);
    close(json_point(&report["origin"]["offset"]), offset, 1e-5);
    // 源文档的节点姿态、共享网格和顶点一个都不动。
    for (name, global) in &expected {
        let id = match *name {
            "选区根" => root,
            "茶盘" => first,
            "桌脚" => second,
            _ => third,
        };
        assert_eq!(doc.world.get::<Node>(id).unwrap().global, *global, "{name}");
    }
    assert_eq!(
        doc.world.get::<Geometry>(first).unwrap().0[0].positions,
        positions
    );
    assert!(Arc::ptr_eq(
        &doc.world.get::<Geometry>(first).unwrap().0,
        &doc.world.get::<Geometry>(third).unwrap().0
    ));
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("选区底心.usdz");
    export.save(&path)?;
    let mut copy = Usd.open(&path)?;
    let raster = copy.extract()?;
    let center_after = (raster.min + raster.max) * 0.5;
    close(
        [center_after.x, raster.min.y, center_after.z],
        [0.; 3],
        1e-3,
    );
    close(
        (raster.max - raster.min).to_array(),
        (max - min).to_array(),
        1e-4,
    );
    let mut found = HashMap::new();
    {
        let tree = Trees.get(&mut copy.world);
        let root_copy = tree.search(None, "选区根");
        assert_eq!(root_copy.len(), 1);
        assert_eq!(tree.nodes[&root_copy[0]].children.len(), 3);
        assert!(tree.search(None, "空组").is_empty());
        for name in ["选区根", "茶盘", "桌脚", "另一茶盘"] {
            let ids: Vec<_> = tree
                .search(None, name)
                .into_iter()
                .filter(|id| tree.nodes[id].name.as_ref() == name)
                .collect();
            assert_eq!(ids.len(), 1, "{name}");
            found.insert(name, ids[0]);
        }
    }
    for (name, global) in expected {
        let mut want = global;
        want.w_axis = (want.w_axis.truncate() + Vec3::from(offset)).extend(1.);
        let node = copy.world.get::<Node>(found[name]).unwrap();
        assert!(node.global.abs_diff_eq(want, 1e-4), "{name}");
        assert!(
            glam::Mat3::from_mat4(node.global).abs_diff_eq(glam::Mat3::from_mat4(global), 1e-5),
            "{name} 的朝向或比例变了"
        );
    }
    let tray = copy.world.get::<Geometry>(found["茶盘"]).unwrap();
    let other = copy.world.get::<Geometry>(found["另一茶盘"]).unwrap();
    assert!(Arc::ptr_eq(&tray.0, &other.0), "共享实例被拆散");
    let items = &copy.world.resource::<Contents>().items;
    assert_eq!(items.len(), 2);
    let mut names: Vec<_> = items.iter().map(|(_, n, _)| n.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["托盘", "桌脚"]);
    assert!(items.iter().all(|(_, _, r)| r.maps[0].is_some()));
    Ok(())
}

#[test]
fn selection_export_top_center_custom_and_world_origins() -> Result<()> {
    let Fixture {
        mut doc,
        root,
        first,
        second,
        third,
        ..
    } = fixture()?;
    let (min, max) = world_bounds(&doc, &[first, second, third]);
    let center = (min + max) * 0.5;
    let top = [center.x, max.y, center.z];
    let dir = tempfile::tempdir()?;
    // 旧调用默认世界坐标，回执给出 world 零点与零偏移。
    let legacy = doc.export_selection(&[root])?;
    assert_eq!(
        legacy.summary()["origin"],
        serde_json::json!({"mode":"world","point":[0.0,0.0,0.0],"offset":[0.0,0.0,0.0]})
    );
    assert!(doc.export_snapshot(None)?.summary().get("origin").is_none());
    let path = dir.path().join("原位.usdz");
    legacy.save(&path)?;
    let mut copy = Usd.open(&path)?;
    let raster = copy.extract()?;
    close(raster.min.to_array(), min.to_array(), 1e-4);
    close(raster.max.to_array(), max.to_array(), 1e-4);
    // 顶面中心。
    let export = doc.export_selection_at(&[root], SelectionOrigin::TopCenter)?;
    let report = export.summary();
    assert_eq!(report["origin"]["mode"], "top_center");
    close(json_point(&report["origin"]["point"]), top, 1e-5);
    close(
        json_point(&report["origin"]["offset"]),
        top.map(|v| -v),
        1e-5,
    );
    let path = dir.path().join("选区顶心.usdz");
    export.save(&path)?;
    let mut copy = Usd.open(&path)?;
    let raster = copy.extract()?;
    let center_after = (raster.min + raster.max) * 0.5;
    close(
        [center_after.x, raster.max.y, center_after.z],
        [0.; 3],
        1e-3,
    );
    // 自定义世界挂点。
    let point = [1.25, -3.5, 2.0];
    let export = doc.export_selection_at(&[root], SelectionOrigin::Custom { point })?;
    let report = export.summary();
    assert_eq!(report["origin"]["mode"], "custom");
    close(json_point(&report["origin"]["point"]), point, 0.);
    close(
        json_point(&report["origin"]["offset"]),
        point.map(|v| -v),
        0.,
    );
    let path = dir.path().join("选区挂点.usdz");
    export.save(&path)?;
    let mut copy = Usd.open(&path)?;
    let raster = copy.extract()?;
    close(
        raster.min.to_array(),
        (min - Vec3::from(point)).to_array(),
        1e-4,
    );
    close(
        raster.max.to_array(),
        (max - Vec3::from(point)).to_array(),
        1e-4,
    );
    // 非有限挂点不通过。
    assert!(
        doc.export_selection_at(
            &[root],
            SelectionOrigin::Custom {
                point: [f32::NAN, 0., 0.]
            }
        )
        .is_err()
    );
    Ok(())
}
