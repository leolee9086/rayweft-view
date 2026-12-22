use super::*;
#[derive(bevy_ecs::component::Component)]
struct Emitter;
struct Grid;
impl Plugin for Grid {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, c: Context, _: &()) -> Result<(), Self::ApplyError> {
        use crate::scene::Node;
        use bevy_ecs::entity::Entity;
        // 同一插件可以同时贡献约束和非灯光标记，无需在宿主增加实体枚举。
        c.try_service::<Gizmos>()
            .map_err(std::io::Error::other)?
            .register_markers(&c, "grid", |world, _, out| {
                let Some(mut nodes) = world.try_query::<(Entity, &Node, &Emitter)>() else {
                    return;
                };
                for (entity, node, _) in nodes.iter(world) {
                    out.icons.push(markers::Icon {
                        entity,
                        anchor: node.global.w_axis.truncate(),
                        paths: &[&[[-4., 0.], [0., 4.], [4., 0.], [0., -4.], [-4., 0.]]],
                        rgb: [255, 170, 10],
                        hit_radius: 6.,
                    });
                }
            })
            .map_err(std::io::Error::other)?;
        c.try_service::<Gizmos>()
            .map_err(std::io::Error::other)?
            .register_handle(
                &c,
                HandleSpec::new("grid", Shape3::Arrow([-1., 0., 0.]), [255, 123, 3], 105.),
                |d| Ok(d.map(f32::round)),
            )
            .map_err(std::io::Error::other)
    }
}
#[test]
fn gizmo_extension_lifecycle() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = Context::new();
    macro_rules! mount {
        ($p:expr) => {
            rt.block_on(ctx.spawn(cordis::PreparedPlugin::from_input($p, ())))
                .map_err(|e| anyhow::anyhow!("{e}"))?
        };
    }
    let _t = mount!(crate::transforms::TransformPlugin);
    let _g = mount!(GizmoPlugin);
    let standard = mount!(TranslationHandles);
    let api = ctx.try_service::<Gizmos>()?;
    // 仅挂载编辑服务；没有窗口、GPU、Trace 或材质插件。
    let mut w = World::new();
    let id = w
        .spawn(crate::scene::Node {
            source_index: 0,
            parent: None,
            local: glam::Mat4::IDENTITY,
            global: glam::Mat4::IDENTITY,
        })
        .id();
    let ids = vec![id.to_bits().to_string()];
    let read = |w: &World| {
        w.get::<crate::scene::Node>(id)
            .unwrap()
            .global
            .w_axis
            .truncate()
    };
    for commit in [false, true] {
        api.begin(&mut w, ids.clone(), "xz".into(), false, None)?;
        let changes = api.sample(&mut w, None, Some([1., 4., -2.]), None, |_, changes| {
            Ok(changes.to_vec())
        })?;
        assert_eq!(changes, [id]);
        assert_eq!(read(&w), glam::Vec3::new(1., 0., -2.));
        api.sample(&mut w, None, None, Some(commit), |_, _| Ok(()))?;
        assert!(!w.contains_resource::<Gesture>());
        if commit {
            api.api.undo(&mut w)?;
        }
        assert_eq!(read(&w), glam::Vec3::ZERO);
    }
    let affine = mount!(AffineHandles);
    // 主选在原点，枢轴在 (1,0,0)。多次预览必须从按下姿态计算。
    api.begin(
        &mut w,
        ids.clone(),
        "rotate_z".into(),
        false,
        Some([1., 0., 0.]),
    )?;
    for deg in [45., 90.] {
        api.sample(&mut w, None, Some([9., 8., deg]), None, |_, _| Ok(()))?;
    }
    assert!(read(&w).abs_diff_eq(glam::Vec3::new(1., -1., 0.), 1e-5));
    api.sample(&mut w, None, None, Some(true), |_, _| Ok(()))?;
    api.api.undo(&mut w)?;
    for name in ["scale_x", "scale"] {
        api.begin(&mut w, ids.clone(), name.into(), false, Some([1., 0., 0.]))?;
        assert!(
            api.sample(&mut w, None, Some([0.; 3]), None, |_, _| Ok(()))
                .is_err()
        );
        api.sample(&mut w, None, Some([2.; 3]), None, |_, _| Ok(()))?;
        assert_eq!(read(&w), -glam::Vec3::X);
        api.sample(&mut w, None, None, Some(false), |_, _| Ok(()))?;
        assert_eq!(read(&w), glam::Vec3::ZERO);
    }
    // 三角形绕 Z 旋转 45° 后，包围范围的中心会变化。采样时不能用它替换起点。
    let mut triangle = ids.clone();
    for p in [glam::Vec3::X * 4., glam::Vec3::Y * 2.] {
        let m = glam::Mat4::from_translation(p);
        let node = crate::scene::Node {
            source_index: 0,
            parent: None,
            local: m,
            global: m,
        };
        triangle.push(w.spawn(node).id().to_bits().to_string());
    }
    let centered = |w: &mut World, point| {
        api.begin_with_pivot(
            w,
            triangle.clone(),
            "rotate_z".into(),
            false,
            point,
            PivotMode::SelectionCenter,
        )
    };
    assert!(centered(&mut w, Some([0.; 3])).is_err());
    assert!(!w.contains_resource::<Gesture>());
    centered(&mut w, None)?;
    let pivot = [2., 1., 0.];
    assert_eq!(w.resource::<Gesture>().pivot, pivot);
    api.sample(&mut w, None, Some([0., 0., 45.]), None, |_, _| Ok(()))?;
    assert_ne!(api.api.selection_center_handles(&w, &triangle)?, pivot);
    assert_eq!(w.resource::<Gesture>().pivot, pivot);
    api.sample(&mut w, None, Some([0., 0., 90.]), None, |_, _| Ok(()))?;
    assert!(read(&w).abs_diff_eq(glam::Vec3::new(3., -1., 0.), 1e-5));
    api.sample(&mut w, None, None, Some(false), |_, _| Ok(()))?;
    assert_eq!(read(&w), glam::Vec3::ZERO);
    assert_eq!(api.api.selection_center_handles(&w, &triangle)?, pivot);
    rt.block_on(affine.dispose())?;
    let grid = mount!(Grid);
    let before = api.handles();
    assert!(before.iter().any(|h| h.name == "grid"));
    let pinned = api.snapshot("grid")?.0;
    assert_eq!(pinned([1.2, 2.7, 0.])?, [1., 3., 0.]);
    w.entity_mut(id).insert(Emitter);
    let mut markers = markers::Markers::default();
    let collect = |out: &mut markers::Markers| api.collect_markers(&w, &Default::default(), out);
    collect(&mut markers);
    assert_eq!(markers.icons.len(), 1);
    assert_eq!(markers.icons[0].entity, id);
    assert_eq!(markers.icons[0].anchor, read(&w));
    assert!(api.register_markers(&ctx, "grid", |_, _, _| {}).is_err());
    rt.block_on(grid.dispose())?;
    collect(&mut markers);
    assert!(markers.icons.is_empty());
    assert!(!api.handles().iter().any(|h| h.name == "grid"));
    assert_eq!(before.len(), 8);
    assert!(api.snapshot("grid").is_err());
    assert_eq!((api.snapshot("xz")?.0)([1., 2., 3.])?, [1., 0., 3.]);
    rt.block_on(standard.dispose())?;
    assert!(api.handles().is_empty());
    assert!(api.names().is_empty());
    Ok(())
}
