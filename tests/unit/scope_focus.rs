use super::*;
use crate::scene::{Geometry, Primitive};
use glam::{Mat4, Vec3};

fn node(parent: Option<Entity>, source_index: usize, global: Mat4) -> Node {
    Node {
        source_index,
        parent,
        global,
        local: global,
    }
}

fn triangle() -> Geometry {
    Geometry(
        vec![Primitive {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            normals: vec![],
            uv: vec![],
            image: None,
            color: [1.; 4],
            material: None,
        }]
        .into(),
    )
}

fn bump(w: &mut World) {
    w.resource_mut::<crate::transforms::HierarchyRevision>().0 += 1;
}

#[test]
fn root_and_direct_mode_never_frame_the_whole_tree() -> anyhow::Result<()> {
    let mut w = World::new();
    let outer = w.spawn(node(None, 0, Mat4::IDENTITY)).id();
    let inner = w.spawn(node(Some(outer), 1, Mat4::IDENTITY)).id();
    let leaf = w
        .spawn((node(Some(inner), 2, Mat4::IDENTITY), triangle()))
        .id();
    let camera = Orbit::fit(Vec3::splat(-2.), Vec3::splat(2.), 640. / 480.);
    let size = [640, 480];
    let mut scope = Scope::default();
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    // 根范围：整棵树不是范围，不画框也不淡化。
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert!(scope.members.is_empty());
    assert!(scope.project(camera, size).is_none());
    // 进入组合后框住后代；选中范围内的项只改选集，不重建范围。
    assert!(Trees.enter(&mut w, outer)?);
    assert!(Trees.enter(&mut w, inner)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([leaf]));
    assert!(scope.project(camera, size).is_some());
    Trees.select(&mut w, leaf)?;
    assert!(!scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([leaf]));
    // 直接模式即使保留进入路径，也不得据它画框或淡化。
    Trees.set_mode(&mut w, SelectionMode::Direct);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert!(scope.members.is_empty());
    assert!(scope.project(camera, size).is_none());
    Ok(())
}

#[test]
fn entering_a_group_frames_only_its_descendants() -> anyhow::Result<()> {
    let mut w = World::new();
    let outer = w.spawn(node(None, 0, Mat4::IDENTITY)).id();
    let inner = w.spawn(node(Some(outer), 1, Mat4::IDENTITY)).id();
    let a = w
        .spawn((node(Some(outer), 2, Mat4::IDENTITY), triangle()))
        .id();
    let b = w
        .spawn((node(Some(inner), 3, Mat4::IDENTITY), triangle()))
        .id();
    let other = w.spawn((node(None, 4, Mat4::IDENTITY), triangle())).id();
    let mut scope = Scope::default();
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    assert!(Trees.enter(&mut w, outer)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([a, b]));
    assert!(!scope.members.contains(&other));
    // 同一路径不重建，也不在每帧遍历层级。
    assert!(!scope.sync(1, &Trees, &mut w, &[]));
    assert!(!scope.bounds_dirty);
    // 再进一层只保留最内层组合的后代。
    assert!(Trees.enter(&mut w, inner)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([b]));
    // 退出一层选回刚离开的组合，范围回到外层。
    assert!(Trees.leave(&mut w, 1)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([a, b]));
    assert!(Trees.leave(&mut w, 0)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert!(scope.members.is_empty());
    Ok(())
}

#[test]
fn stale_scope_path_falls_back_to_the_deepest_live_group() -> anyhow::Result<()> {
    let mut w = World::new();
    let outer = w.spawn(node(None, 0, Mat4::IDENTITY)).id();
    let inner = w.spawn(node(Some(outer), 1, Mat4::IDENTITY)).id();
    let a = w
        .spawn((node(Some(outer), 2, Mat4::IDENTITY), triangle()))
        .id();
    let b = w
        .spawn((node(Some(inner), 3, Mat4::IDENTITY), triangle()))
        .id();
    let mut scope = Scope::default();
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    assert!(Trees.enter(&mut w, outer)?);
    assert!(Trees.enter(&mut w, inner)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([b]));
    // 路径暂含已移除实体：与 scope_target 同口径退到仍存活的最深组合。
    w.despawn(inner);
    bump(&mut w);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([a]));
    Ok(())
}

#[test]
fn structure_and_document_changes_rebuild_while_poses_only_refresh() -> anyhow::Result<()> {
    let mut w = World::new();
    let outer = w.spawn(node(None, 0, Mat4::IDENTITY)).id();
    let a = w
        .spawn((node(Some(outer), 1, Mat4::IDENTITY), triangle()))
        .id();
    let other = w.spawn((node(None, 2, Mat4::IDENTITY), triangle())).id();
    let mut scope = Scope::default();
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    assert!(Trees.enter(&mut w, outer)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([a]));
    let camera = Orbit::fit(Vec3::splat(-1.), Vec3::splat(2.), 640. / 480.);
    let size = [640, 480];
    let first = scope.project(camera, size).expect("范围框");
    // 范围外移动不影响范围框，也不重建实例集。
    scope.moved(other);
    assert!(!scope.bounds_dirty);
    assert!(!scope.sync(1, &Trees, &mut w, &[]));
    // 范围内移动只刷新包围盒，不重建实例集。
    w.get_mut::<Node>(a).unwrap().global = Mat4::from_translation(Vec3::X * 2.);
    scope.moved(a);
    assert!(scope.bounds_dirty);
    assert!(scope.project(camera, size).is_none());
    assert!(!scope.sync(1, &Trees, &mut w, &[]));
    assert!(!scope.bounds_dirty);
    let second = scope.project(camera, size).expect("刷新后的范围框");
    assert_ne!(second, first, "范围框应跟随移动后的几何");
    // 结构版本变化：新成员进入范围，需要重建。
    let c = w
        .spawn((node(Some(outer), 3, Mat4::IDENTITY), triangle()))
        .id();
    bump(&mut w);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([a, c]));
    // 换文档同样重建。
    assert!(scope.sync(2, &Trees, &mut w, &[]));
    // 清空后不再保留范围或三维框。
    scope.clear();
    assert!(scope.members.is_empty());
    assert!(scope.project(camera, size).is_none());
    Ok(())
}

#[test]
fn perspective_box_uses_the_entered_groups_axes_for_all_eight_corners() -> anyhow::Result<()> {
    let mut w = World::new();
    // 组自身旋转、镜像、非均匀缩放。两个平面沿局部 Z 分层，其中一个挂在旋转子组下。
    let model = Mat4::from_scale_rotation_translation(
        Vec3::new(-2., 0.75, 1.5),
        glam::Quat::from_rotation_y(0.65),
        Vec3::new(2., 1., -3.),
    );
    let root = w.spawn(node(None, 0, model)).id();
    let add = |w: &mut World, parent, index, local| {
        let global = w.get::<Node>(parent).unwrap().global * local;
        w.spawn(Node {
            local,
            ..node(Some(parent), index, global)
        })
        .id()
    };
    let a = add(&mut w, root, 1, Mat4::IDENTITY);
    let child = add(
        &mut w,
        root,
        2,
        Mat4::from_translation(Vec3::new(-1., -2., 3.))
            * Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2),
    );
    let b = add(&mut w, child, 3, Mat4::from_scale(Vec3::new(2., 1., 1.)));
    let mesh = triangle();
    w.entity_mut(a).insert(mesh.clone());
    w.entity_mut(b).insert(mesh);
    let mut scope = Scope::default();
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    assert!(Trees.enter(&mut w, root)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(scope.members, HashSet::from([a, b]));
    let mut camera = Orbit::fit(Vec3::splat(-10.), Vec3::splat(10.), 1.);
    let first = scope.project(camera, [800, 800]).unwrap();
    for (i, corner) in first.iter().enumerate() {
        let p = Vec3::new([-2., 1.][i & 1], [-2., 1.][(i >> 1) & 1], [0., 3.][i >> 2]);
        let expected = camera.matrix(1.) * model.transform_point3(p).extend(1.);
        assert!(
            glam::Vec4::from(*corner).abs_diff_eq(expected, 2e-5),
            "角 {i}: {corner:?} != {expected:?}"
        );
    }
    assert_ne!(first[0][3], first[4][3], "前后棱保留不同的透视深度");
    assert_eq!(scope.project(camera, [800, 800]), Some(first));
    assert_ne!(scope.project(camera, [1200, 800]), Some(first));
    camera.rotate(0.17, -0.12);
    assert_ne!(scope.project(camera, [800, 800]), Some(first));
    assert!(scope.project(camera, [0, 800]).is_none());
    Ok(())
}

#[test]
fn flat_large_group_shares_mesh_bounds_and_never_invents_missing_extents() -> anyhow::Result<()> {
    let mut w = World::new();
    let root = w.spawn(node(None, 0, Mat4::IDENTITY)).id();
    let mesh = triangle();
    let count = rayweft_outline::MAX_BOXES + 1;
    for i in 0..count {
        let pose = Mat4::from_translation(Vec3::X * i as f32);
        w.spawn((node(Some(root), i + 1, pose), mesh.clone()));
    }
    let mut scope = Scope::default();
    Trees.set_mode(&mut w, SelectionMode::Hierarchical);
    assert!(Trees.enter(&mut w, root)?);
    assert!(scope.sync(1, &Trees, &mut w, &[]));
    assert_eq!(w.resource::<Bounds>().len(), 1);
    let bounds = scope.bounds.as_ref().unwrap();
    assert_eq!(bounds.local.min, Vec3::ZERO);
    assert_eq!(bounds.local.max, Vec3::new(count as f32, 1., 0.));
    let corners = bounds.project(Mat4::IDENTITY);
    assert_eq!(corners[..4], corners[4..]);
    let id = *scope.members.iter().next().unwrap();
    w.get_mut::<Node>(id).unwrap().global = Mat4::NAN;
    scope.moved(id);
    assert!(!scope.sync(1, &Trees, &mut w, &[]));
    assert!(scope.bounds.is_none(), "不画缺失成员的残框");
    w.get_mut::<Node>(id).unwrap().global = Mat4::IDENTITY;
    w.get_mut::<Node>(root).unwrap().global = Mat4::from_scale(Vec3::new(1., 0., 1.));
    scope.moved(root);
    assert!(!scope.sync(1, &Trees, &mut w, &[]));
    assert!(scope.bounds.is_none(), "组坐标奇异时不能沿用之前的盒");
    Ok(())
}
