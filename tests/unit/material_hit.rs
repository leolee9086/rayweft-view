use super::{BASE, Editor, SurfaceId, World};
use glam::{Mat4, Vec3};
use rayweft_view::{
    materials::row_for_hit,
    picking::Picking,
    scene::{Geometry, Node, Primitive},
};

#[test]
fn nearest_scaled_surface() {
    let mut w = World::new();
    Editor.attach(
        &mut w,
        vec![(SurfaceId::World(9), BASE), (SurfaceId::World(1), BASE)],
    );
    for (i, z, scale) in [(1, 0., 10.), (9, 1., 0.1)] {
        let m = Mat4::from_translation(Vec3::Z * z) * Mat4::from_scale(Vec3::splat(scale));
        w.spawn((
            Node {
                source_index: i,
                parent: None,
                local: m,
                global: m,
            },
            Geometry(
                vec![Primitive {
                    positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
                    indices: vec![0, 1, 2],
                    normals: vec![],
                    uv: vec![],
                    image: None,
                    color: [1.; 4],
                    material: Some(i),
                }]
                .into(),
            ),
        ));
    }
    // 按距离选到 9，再从排序后的 [1, 9] 找行。不能把文档编号当成行号。
    let front = Picking.ray(&mut w, Vec3::Z * 3., -Vec3::Z).unwrap();
    assert_eq!(front.material, Some(9));
    assert_eq!(row_for_hit(&w, &front), Some(1));
    assert!(Picking.ray(&mut w, Vec3::Z * 3., Vec3::Z).is_none());

    // 前景暂缺材质时仍然遮住后景，不能把贴图拖到后面的槽上。
    Editor.attach(&mut w, vec![(SurfaceId::World(1), BASE)]);
    assert_eq!(row_for_hit(&w, &front), None);
    w.get_mut::<Node>(front.entity).unwrap().global.w_axis.x = 2.;
    let back = Picking.ray(&mut w, Vec3::Z * 3., -Vec3::Z).unwrap();
    assert_eq!(back.material, Some(1));
    assert_eq!(row_for_hit(&w, &back), Some(0));
}

#[test]
fn default_slot_requires_a_matching_row() {
    let mut w = World::new();
    let hit = rayweft_view::picking::Hit {
        entity: w.spawn_empty().id(),
        material: None,
        position: Vec3::ZERO,
        normal: Vec3::Z,
        distance: 1.,
    };
    assert_eq!(row_for_hit(&w, &hit), None);
    Editor.attach(&mut w, vec![(SurfaceId::World(0), BASE)]);
    assert_eq!(row_for_hit(&w, &hit), None);
    Editor.attach(
        &mut w,
        vec![
            (SurfaceId::Model("demo".into(), usize::MAX), BASE),
            (SurfaceId::World(0), BASE),
        ],
    );
    assert_eq!(row_for_hit(&w, &hit), Some(1));
}
