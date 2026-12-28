use super::*;
use crate::scene::{Geometry, Primitive};
use glam::{Mat4, Vec2, Vec3};
use rayweft_outline::Box3;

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
    assert!(!scope.footprint.stale());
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
    assert!(!scope.footprint.stale());
    assert!(!scope.sync(1, &Trees, &mut w, &[]));
    // 范围内移动只刷新包围盒，不重建实例集。
    w.get_mut::<Node>(a).unwrap().global = Mat4::from_translation(Vec3::X * 2.);
    scope.moved(a);
    assert!(scope.footprint.stale());
    assert!(scope.project(camera, size).is_none());
    assert!(!scope.sync(1, &Trees, &mut w, &[]));
    assert!(!scope.footprint.stale());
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
    // 清空后不再保留范围或屏幕框。
    scope.clear();
    assert!(scope.members.is_empty());
    assert!(scope.project(camera, size).is_none());
    Ok(())
}

#[test]
fn footprint_frame_is_tight_clamped_and_never_guesses() {
    let size = [513, 309];
    let vp =
        Mat4::perspective_rh(1., 513. / 309., 100., 0.01) * Mat4::from_translation(-Vec3::Z * 4.);
    let min = Vec3::new(-0.5, -0.4, -0.3);
    let max = Vec3::new(0.5, 0.4, 0.3);
    let mut footprint = Footprint::default();
    assert!(footprint.frame(vp, size).is_none(), "空包围盒不猜范围");
    // 与 Scope::sync 相同，刷新前先通知结构或位姿改变。
    footprint.invalidate();
    footprint.refresh(1, |boxes| {
        boxes.push((Box3 { min, max }, Mat4::IDENTITY));
    });
    let frame = footprint.frame(vp, size).expect("范围框");
    let mut lo = Vec2::splat(f32::INFINITY);
    let mut hi = -lo;
    for x in [min.x, max.x] {
        for y in [min.y, max.y] {
            for z in [min.z, max.z] {
                let p = vp * Vec3::new(x, y, z).extend(1.);
                let px = (Vec2::new(p.x, -p.y) / p.w + Vec2::ONE)
                    * Vec2::new(size[0] as f32, size[1] as f32)
                    * 0.5;
                lo = lo.min(px);
                hi = hi.max(px);
            }
        }
    }
    assert!(
        frame[0] <= lo.x && frame[1] <= lo.y && frame[2] >= hi.x && frame[3] >= hi.y,
        "框必须包住投影：{frame:?} 不包住 {lo:?}..{hi:?}"
    );
    assert!(
        frame[0] >= lo.x - 1.
            && frame[1] >= lo.y - 1.
            && frame[2] <= hi.x + 1.
            && frame[3] <= hi.y + 1.,
        "框不能松到超过 1 px：{frame:?} 对 {lo:?}..{hi:?}"
    );
    // 超出视口的部分夹到边界。
    footprint.invalidate();
    footprint.refresh(1, |boxes| {
        boxes.push((
            Box3 { min, max },
            Mat4::from_translation(Vec3::new(-3.6, 0., 0.)),
        ));
    });
    let edge = footprint.frame(vp, size).expect("贴边范围框");
    assert_eq!(edge[0], 0., "左侧越界应夹到视口");
    assert!(edge[2] > edge[0] && edge[3] > edge[1]);
    assert!(edge[2] <= size[0] as f32 && edge[3] <= size[1] as f32);
    // 未刷新、跨眼平面、超上限或数量不符都不猜。
    footprint.invalidate();
    assert!(footprint.frame(vp, size).is_none());
    footprint.refresh(1, |boxes| {
        boxes.push((Box3 { min, max }, Mat4::from_translation(Vec3::Z * 4.)));
    });
    assert!(footprint.frame(vp, size).is_none());
    footprint.invalidate();
    footprint.refresh(300, |boxes| {
        boxes.push((Box3 { min, max }, Mat4::IDENTITY));
    });
    assert!(footprint.frame(vp, size).is_none());
    footprint.invalidate();
    footprint.refresh(2, |boxes| {
        boxes.push((Box3 { min, max }, Mat4::IDENTITY));
    });
    assert!(footprint.frame(vp, size).is_none());
}

#[test]
fn frame_style_packs_one_uniform_and_skips_empty_draws() {
    let style = rayweft_outline::FrameStyle {
        rect: [10., 20., 110., 80.],
        ink: [0.2, 0.4, 0.6],
        width: 1.5,
        dash: 9.,
        duty: 0.55,
    };
    assert!(style.visible());
    let u = style.uniform();
    assert_eq!(u.len(), 12);
    assert_eq!(&u[0..4], &[10., 20., 110., 80.]);
    assert_eq!(&u[4..8], &[0.2, 0.4, 0.6, 1.5]);
    assert_eq!(&u[8..10], &[9., 0.55]);
    // 线宽为 0 或框退化时整次绘制可省。
    let hidden = rayweft_outline::FrameStyle { width: 0., ..style };
    assert!(!hidden.visible());
    let flat = rayweft_outline::FrameStyle {
        rect: [10., 20., 10., 80.],
        ..style
    };
    assert!(!flat.visible());
    // 没有虚线周期就是实线。
    let solid = rayweft_outline::FrameStyle { dash: 0., ..style };
    assert_eq!(&solid.uniform()[8..10], &[1., 1.]);
}
