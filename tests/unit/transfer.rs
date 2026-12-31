use super::*;
use crate::{
    import::ModelFormat,
    light_rig::{Distribution, Photometry},
    transforms::lights::Lamp,
};
use glam::Vec3;
use threert_render::desc::Light;

fn fixture() -> Result<Document> {
    let mut doc = Document {
        world: World::new(),
        images: HashMap::new(),
        render_asset: None,
    };
    doc.world.insert_resource(MaterialCount(1));
    let mut recipe = Recipe::default();
    recipe.settings.rough = 0.375;
    recipe.maps[0] = Some(Arc::new(RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([19, 51, 197, 255]),
    )));
    recipe.maps[4] = recipe.maps[0].clone();
    recipe.height_map = recipe.maps[0].clone();
    recipe.settings.height_map = true;
    recipe.settings.height = 0.01;
    doc.world.insert_resource(Originals([(0, recipe)].into()));
    let mesh = Geometry(Arc::from([Primitive {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        indices: vec![0, 1, 2],
        normals: vec![],
        uv: vec![],
        color: [1.; 4],
        material: Some(0),
        image: None,
    }]));
    let group = Transforms.group(&mut doc.world, None, "组")?;
    let p = Mat4::from_translation(Vec3::X);
    let mut node = doc.world.get_mut::<Node>(group).unwrap();
    node.global = p;
    node.local = p;
    for (index, y) in [1., 3.].into_iter().enumerate() {
        let local = Mat4::from_translation(Vec3::Y * y);
        doc.world.spawn((
            mesh.clone(),
            Label("实例".into()),
            Node {
                source_index: index,
                local,
                global: p * local,
                parent: Some(group),
            },
        ));
    }
    let lamp = Transforms.group(&mut doc.world, None, "日光")?;
    let light = Light::Directional {
        color: [0.9, 0.8, 0.7],
        cast_shadow: false,
        intensity: 5.,
        angular_diameter: 3.,
        volumetric_scattering: 0.3,
        specular_scale: 0.8,
    };
    doc.world
        .entity_mut(lamp)
        .insert((Lamp::new(&light), Distribution::default()));
    Ok(doc)
}

fn roots(doc: &mut Document) -> Vec<Entity> {
    doc.world
        .query::<(Entity, &Node)>()
        .iter(&doc.world)
        .filter_map(|(id, n)| n.parent.is_none().then_some(id))
        .collect()
}

#[test]
fn copied_subtree_preserves_reordered_siblings_and_root_order() -> Result<()> {
    use crate::transforms::organize::{DropAt, relocate};
    let mut doc = fixture()?;
    let w = &mut doc.world;
    let tree = Trees.get(w);
    let [group, light] = tree.roots[..] else {
        panic!("组和日光")
    };
    let [a, b] = tree.nodes[&group].children[..] else {
        panic!("两个实例")
    };
    Transforms.rename(w, b, "先显示")?;
    for (id, target) in [(b, a), (light, group)] {
        relocate(w, &[id], DropAt::Before(target))
            .run(&Transforms, w, &mut |_, _| Ok((0, false)))?;
    }
    let bytes = Selection::capture(&mut doc, &[group, light, a])?.encode()?;
    let (mut copy, _) = Prepared::decode(&bytes)?.into_document()?;
    let tree = Trees.get(&mut copy.world);
    let names: Vec<_> = tree
        .preorder()
        .map(|id| tree.nodes[&id].name.as_ref())
        .collect();
    assert_eq!(names, ["日光", "组", "先显示", "实例"]);
    Ok(())
}

#[test]
fn selection_round_trip_and_history() -> Result<()> {
    let mut doc = fixture()?;
    let mut ids = roots(&mut doc);
    let child = doc.extract()?.entities[0];
    ids.extend([child, child]);
    let bytes = Selection::capture(&mut doc, &ids)?.encode()?;
    let batch = Prepared::decode(&bytes)?;
    assert_eq!(batch.ids.len(), 4);
    assert_eq!(batch.document.images.len(), 1);
    let first = batch.raster.as_ref().unwrap();
    assert_eq!((first.vertices.len(), first.triangles), (3, 2));
    let src = first.entities.clone();
    // 目标是已经能在原生光追中渲染的文档；源仍故意缺法线和 UV，覆盖导入时的转换。
    let (mut dst, _) = Prepared::decode(&bytes)?.into_document()?;
    let (template, map) = batch.append_to(&mut dst, |_, _| Ok(()))?;
    let a = map[&src[0]];
    let b = map[&src[1]];
    let w = &mut dst.world;
    let mesh = |id| &w.get::<Geometry>(id).unwrap().0;
    assert!(Arc::ptr_eq(mesh(a), mesh(b)));
    assert_eq!(mesh(a)[0].material, Some(1));
    let recipe = &w.resource::<Originals>().0[&1];
    assert_eq!(recipe.settings.rough, 0.375);
    assert_eq!(recipe.settings.height, 0.01);
    assert!(recipe.settings.height_map);
    assert!(Arc::ptr_eq(
        recipe.height_map.as_ref().unwrap(),
        recipe.maps[0].as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        recipe.maps[0].as_ref().unwrap(),
        recipe.maps[4].as_ref().unwrap()
    ));
    assert_eq!(
        recipe.maps[0].as_ref().unwrap().get_pixel(1, 1).0,
        [19, 51, 197, 255]
    );
    let new_roots = Trees.export_roots(w)?;
    assert_eq!(new_roots.len(), 2);
    let lamp = *new_roots
        .iter()
        .find(|&&id| w.get::<Photometry>(id).is_some())
        .unwrap();
    assert!(!w.entity(lamp).contains::<crate::trace::RigLight>());
    Transforms.replay_with(w, false, |_, _| Ok(()))?;
    assert!(w.get::<Node>(a).is_none() && w.get::<Node>(lamp).is_none());
    Transforms.replay_with(w, true, |_, _| Ok(()))?;
    assert!(w.get::<Node>(a).is_some() && w.get::<Node>(lamp).is_some());
    Transforms.delete_branches(w, &new_roots, |_, _| Ok(()))?;
    assert!(w.get::<Node>(b).is_none());
    let second = template.repeat(&mut dst, |_, _| Ok(()))?;
    assert_ne!(second[&a], a);
    assert!(Arc::ptr_eq(
        &dst.world.get::<Geometry>(second[&a]).unwrap().0,
        &template.geometry[0].0
    ));
    assert_eq!(dst.world.resource::<MaterialCount>().0, 2);
    let mut scene = threert_render::world::World::default();
    crate::trace::populate(&mut scene, &dst.native_snapshot().unwrap())?;
    Ok(())
}

#[test]
fn child_in_world_space_and_corrupt_payload() -> Result<()> {
    let mut src = fixture()?;
    let id = src.extract()?.entities[0];
    let pose = src.world.get::<Node>(id).unwrap().global;
    let mut bytes = Selection::capture(&mut src, &[id])?.encode()?;
    let (mut doc, cache) = Prepared::decode(&bytes)?.into_document()?;
    let new_id = doc.extract()?.entities[0];
    let n = doc.world.get::<Node>(new_id).unwrap();
    assert_eq!((n.local, n.global, n.parent), (pose, pose, None));
    assert!(cache.repeat(&mut src, |_, _| Ok(())).is_err());
    bytes.pop();
    assert!(Prepared::decode(&bytes).is_err());
    bytes.push(255);
    assert!(Prepared::decode(&bytes).is_err());
    Ok(())
}

#[test]
fn lights_only_never_require_geometry_and_reject_atomically() -> Result<()> {
    let mut src = fixture()?;
    let id = src
        .world
        .query_filtered::<Entity, bevy_ecs::prelude::With<Lamp>>()
        .single(&src.world)?;
    let bytes = Selection::capture(&mut src, &[id])?.encode()?;
    let batch = Prepared::decode(&bytes)?;
    assert!(batch.raster.is_none());
    let before = roots(&mut src);
    assert!(
        batch
            .append_to(&mut src, |_, _| anyhow::bail!("设备拒绝"))
            .is_err()
    );
    assert_eq!(roots(&mut src), before);
    let (t, _) = Prepared::decode(&bytes)?.append_to(&mut src, |w, ids| {
        ensure!(ids.len() == 1 && w.get::<Photometry>(ids[0]).is_some());
        Ok(())
    })?;
    t.repeat(&mut src, |_, _| Ok(()))?;
    assert_eq!(roots(&mut src).len(), before.len() + 2);
    Ok(())
}

#[test]
fn clipboard_rules_bake_inherited_hide_and_join_target_current_state() -> Result<()> {
    use crate::display::{self, Edit, Rule};
    let mut src = fixture()?;
    let group = Trees.get(&mut src.world).roots[0];
    let child = Trees.get(&mut src.world).nodes[&group].children[0];
    display::operation(&src.world, Edit::Set(vec![group], Rule::Hide)).run(
        &Transforms,
        &mut src.world,
        &mut |_, _| Ok((0, false)),
    )?;
    // 只复制被祖先隐藏的子项：脱离父链后隐藏必须固化为它自己的规则。
    let bytes = Selection::capture(&mut src, &[child])?.encode()?;
    let (mut alone, _) = Prepared::decode(&bytes)?.into_document()?;
    let only = alone.extract()?.entities[0];
    assert!(display::hidden(&alone.world).contains(&only));
    // 粘贴到已有状态的文档：规则并入当前状态，不新增状态、不覆盖目标当前状态。
    let mut dst = fixture()?;
    let other = Trees.get(&mut dst.world).roots[1];
    display::operation(&dst.world, Edit::Set(vec![other], Rule::Hide)).run(
        &Transforms,
        &mut dst.world,
        &mut |_, _| Ok((0, false)),
    )?;
    let states = display::list(&dst.world);
    let current = display::current(&dst.world);
    let batch = Prepared::decode(&bytes)?;
    let (template, map) = batch.append_to(&mut dst, |_, _| Ok(()))?;
    assert_eq!(display::list(&dst.world), states, "粘贴不应新增或改写状态");
    assert_eq!(display::current(&dst.world), current);
    let first = *map.values().next().unwrap();
    assert!(display::hidden(&dst.world).contains(&first));
    assert!(display::hidden(&dst.world).contains(&other));
    // 重复粘贴的每个副本都获得同样的局部规则。
    let second = template.repeat(&mut dst, |_, _| Ok(()))?;
    let again = *second.values().next().unwrap();
    assert_ne!(again, first);
    assert!(display::hidden(&dst.world).contains(&again));
    Ok(())
}

#[test]
#[ignore = "通过 RAYWEFT_CLIP_SKP 指定本地文件；仅测数据路径，不含系统剪贴板和 GPU"]
fn bench_skp_selection() -> Result<()> {
    use std::time::Instant;
    let file = std::env::var("RAYWEFT_CLIP_SKP")?;
    let mut doc = crate::sketchup::SketchUp::default().open(file.as_ref())?;
    let ids = roots(&mut doc);
    let mut dst = fixture()?;
    let start = Instant::now();
    let selection = Selection::capture(&mut doc, &ids)?;
    let frozen = Instant::now();
    let bytes = selection.encode()?;
    let encoded = Instant::now();
    let batch = Prepared::decode(&bytes)?;
    let ready = Instant::now();
    let triangles = batch.raster.as_ref().unwrap().triangles;
    let (t, map) = batch.append_to(&mut dst, |_, _| Ok(()))?;
    let first = Instant::now();
    t.repeat(&mut dst, |_, _| Ok(()))?;
    eprintln!(
        "selection_bench triangles={triangles} entities={} bytes={} freeze={:?} encode={:?} decode_preview={:?} append={:?} repeat={:?}",
        map.len(),
        bytes.len(),
        frozen - start,
        encoded - frozen,
        ready - encoded,
        first - ready,
        first.elapsed()
    );
    Ok(())
}
