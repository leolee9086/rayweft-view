use super::*;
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
    let back = Picking.ray(&mut w, Vec3::NEG_Z * 3., Vec3::Z).unwrap();
    assert_eq!(back.entity, near);
    assert!(back.normal.abs_diff_eq(Vec3::NEG_Z, 1e-5));
    w.get_mut::<Node>(near).unwrap().global.w_axis.x = 5.;
    assert_eq!(center(&mut w).entity, far);
    assert_eq!(w.resource::<Bounds>().0.len(), 1);
    assert!(Picking.pixel(&mut w, cam, [800, 600], [800., 0.]).is_err());
    Ok(())
}
