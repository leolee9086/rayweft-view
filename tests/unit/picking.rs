use super::*;
use crate::scene::Primitive;
use glam::Mat4;
#[test]
fn shared_mesh_nearest_and_move() -> anyhow::Result<()> {
    let mut w = World::new();
    let g = Geometry(
        vec![Primitive {
            positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            material: Some(3),
            color: [1.; 4],
            image: None,
            normals: vec![],
            uv: vec![],
        }]
        .into(),
    );
    let mut spawn = |z, s| {
        let m = Mat4::from_scale_rotation_translation(
            Vec3::new(1., 1., s),
            glam::Quat::IDENTITY,
            Vec3::Z * z,
        );
        w.spawn((
            Node {
                source_index: 0,
                parent: None,
                local: m,
                global: m,
            },
            g.clone(),
        ))
        .id()
    };
    let far = spawn(-4., 50.);
    let near = spawn(-2., 0.1);
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).look_at(Vec3::ZERO, Vec3::NEG_Z)?;
    let center = |w: &mut World| {
        Picking
            .pixel(w, cam, [800, 600], [400., 300.])
            .unwrap()
            .unwrap()
    };
    let hit = center(&mut w);
    assert_eq!(hit.entity, near);
    assert_eq!(hit.material, Some(3));
    assert!(hit.position.abs_diff_eq(Vec3::NEG_Z * 2., 1e-5));
    assert!(hit.normal.abs_diff_eq(Vec3::Z, 1e-5));
    let clipped = cam.with_near_clip(3.)?;
    let hit = Picking
        .pixel(&mut w, clipped, [800, 600], [400., 300.])?
        .unwrap();
    assert_eq!(hit.entity, far);
    assert!((hit.distance - 4.).abs() < 1e-5);
    // x/z = 0.1 时前片距眼点 2.009975 米，但前向深度仍为 2 米。球形裁切会选错。
    let dir = Vec3::new(0.1, 0., -1.);
    assert_eq!(Picking.ray(&mut w, cam.eye(), dir).unwrap().entity, near);
    let hit = Picking
        .camera_ray(&mut w, cam.with_near_clip(2.005)?, dir)
        .unwrap();
    assert_eq!(hit.entity, far);
    assert!(hit.position.abs_diff_eq(dir * 4., 1e-5));
    assert!((hit.distance - 4. * dir.length()).abs() < 1e-5);
    assert!(Picking.camera_ray(&mut w, clipped, Vec3::Z).is_none());
    let back = Picking.ray(&mut w, Vec3::NEG_Z * 3., Vec3::Z).unwrap();
    assert_eq!(back.entity, near);
    // 同一源网格两个实例：对前片筛选，后片仍可点选；反向上界也必须参与。
    use crate::clipping::{ClipVolume, Filter, Placed, Visibility};
    let only = |id| Filter {
        include: Some([id].into()),
        ..Default::default()
    };
    let cut = Placed::new(ClipVolume::behind(3.), Mat4::IDENTITY, only(near))?;
    w.insert_resource(Visibility::new(vec![cut.clone()]));
    assert_eq!(center(&mut w).entity, far);
    let cap = ClipVolume::new([None, None, Some(-3.)], [None; 3])?;
    w.insert_resource(Visibility::new(vec![
        cut,
        Placed::new(cap, Mat4::IDENTITY, only(far))?,
    ]));
    assert!(Picking.camera_ray(&mut w, cam, Vec3::NEG_Z).is_none());
    w.remove_resource::<Visibility>();
    assert_eq!(center(&mut w).entity, near);
    assert!(back.normal.abs_diff_eq(Vec3::NEG_Z, 1e-5));
    w.get_mut::<Node>(near).unwrap().global.w_axis.x = 5.;
    assert_eq!(center(&mut w).entity, far);
    assert_eq!(w.resource::<Bounds>().len(), 1);
    assert!(Picking.pixel(&mut w, cam, [800, 600], [800., 0.]).is_err());
    Ok(())
}

#[test]
fn offset_camera_preserves_off_axis_pixel_and_bounds() -> anyhow::Result<()> {
    let mut w = World::new();
    let size = [1100, 720];
    let pixel = [831., 273.];
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1100. / 720.).with_vertical_fov(60.)?;
    // 镜头距平面 2 米，近裁面只有约 0.17 毫米。投影到近裁面再减眼位会丢掉横向分量。
    let entity = w
        .spawn((
            Node {
                source_index: 0,
                parent: None,
                local: Mat4::IDENTITY,
                global: Mat4::IDENTITY,
            },
            Geometry(
                vec![Primitive {
                    positions: vec![[-0.2, -0.2, 0.], [0.2, -0.2, 0.], [0., 0.2, 0.]],
                    indices: vec![0, 1, 2],
                    material: Some(9),
                    color: [1.; 4],
                    image: None,
                    normals: vec![],
                    uv: vec![],
                }]
                .into(),
            ),
        ))
        .id();
    for x in [0., 1024., 2048., -2048.] {
        let target = Vec3::X * x;
        let camera = cam.look_at(target + Vec3::Z * 2., target)?;
        let point = target + Vec3::new(0.9, 0.28, 0.);
        w.get_mut::<Node>(entity).unwrap().global = Mat4::from_translation(point);
        let hit = Picking.pixel(&mut w, camera, size, pixel)?.unwrap();
        assert_eq!((hit.entity, hit.material), (entity, Some(9)));
        assert!(hit.position.abs_diff_eq(point, 0.002));
        assert!(Picking.pixel(&mut w, camera, size, [550., 360.])?.is_none());
    }
    for p in [[-1., 0.], [0., 720.], [f32::NAN, 1.], [1., f32::INFINITY]] {
        assert!(Picking.pixel(&mut w, cam, size, p).is_err());
    }
    assert!(Picking.pixel(&mut w, cam, [0, 720], [0., 0.]).is_err());
    Ok(())
}

#[test]
fn hidden_geometry_is_skipped_and_restored_without_boxes() -> anyhow::Result<()> {
    use crate::clipping::Visibility;
    use std::collections::HashSet;
    use std::sync::Arc;
    let mut w = World::new();
    let g = Geometry(
        vec![Primitive {
            positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            material: Some(3),
            color: [1.; 4],
            image: None,
            normals: vec![],
            uv: vec![],
        }]
        .into(),
    );
    let mut spawn = |z| {
        let m = Mat4::from_translation(Vec3::Z * z);
        w.spawn((
            Node {
                source_index: 0,
                parent: None,
                local: m,
                global: m,
            },
            g.clone(),
        ))
        .id()
    };
    let near = spawn(-2.);
    let far = spawn(-4.);
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).look_at(Vec3::ZERO, Vec3::NEG_Z)?;
    let center = |w: &mut World| Picking.pixel(w, cam, [800, 600], [400., 300.]).unwrap();
    assert_eq!(center(&mut w).unwrap().entity, near);
    let mask = |ids: &[Entity]| Arc::new(ids.iter().copied().collect::<HashSet<_>>());
    // 隐藏集没有任何裁剪框：is_empty 只表达无框，几何拾取仍须跳过隐藏实例。
    w.insert_resource(Visibility::mounted(Vec::new(), mask(&[near]), true));
    assert!(w.resource::<Visibility>().is_empty());
    let hit = center(&mut w).unwrap();
    assert_eq!(hit.entity, far);
    assert!(hit.distance > 3.);
    let ray = Picking.ray(&mut w, cam.eye(), Vec3::NEG_Z).unwrap();
    assert_eq!(ray.entity, far);
    // 只隐藏非几何实体不影响几何拾取。
    w.insert_resource(Visibility::mounted(Vec::new(), mask(&[]), false));
    assert_eq!(center(&mut w).unwrap().entity, near);
    // 恢复显示后回到最近实例。
    w.remove_resource::<Visibility>();
    assert_eq!(center(&mut w).unwrap().entity, near);
    Ok(())
}
