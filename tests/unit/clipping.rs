use super::*;
use crate::camera::{Frame, Orbit};
use glam::Quat;

#[test]
fn optional_faces_parallel_boundary_and_flat_bounds() -> Result<()> {
    let min = [Some(-1.), None, Some(-5.)];
    let max = [Some(1.), None, Some(-2.)];
    let b = ClipVolume::new(min, max)?;
    assert_eq!(b.bounds(), (min, max));
    assert_eq!(b.projection_near(), None);
    assert!(b.contains(Vec3::new(1., 1e8, -2.)));
    let ray = |o, d| b.interval(o, d, Interval::FORWARD);
    assert_eq!(
        ray(Vec3::X, Vec3::NEG_Z),
        Some(Interval { start: 2., end: 5. })
    );
    assert_eq!(
        ray(Vec3::NEG_Z * 6., Vec3::Z),
        Some(Interval { start: 1., end: 4. })
    );
    assert!(ray(Vec3::X * 1.01, Vec3::NEG_Z).is_none());
    assert!(ray(Vec3::ZERO, Vec3::Z).is_none());
    assert_eq!(
        Interval::FORWARD.intersect_box(Vec3::ZERO, Vec3::ZERO, Vec3::Z, Vec3::NEG_Z),
        Some(Interval { start: 1., end: 1. })
    );
    assert!(ClipVolume::new(max, max).is_err());
    assert!(ClipVolume::new(max, min).is_err());
    for n in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(ClipVolume::new([Some(n); 3], max).is_err());
    }
    Ok(())
}

#[test]
fn mirror_rotation_scale_and_world_offset_keep_world_parameter() -> Result<()> {
    let shape = ClipVolume::new([Some(-1.); 3], [Some(1.); 3])?;
    let offset = Vec3::new(1e6, -2e6, 8e5);
    let rot = Quat::from_rotation_y(0.7);
    let m = Mat4::from_scale_rotation_translation(Vec3::new(-3., 0.1, 7.), rot, offset);
    let b = Placed::new(shape, m, Filter::default())?;
    let r = b
        .interval(offset, rot * Vec3::X, Interval::FORWARD)
        .unwrap();
    assert_eq!(r.start, 0.);
    assert!((r.end - 3.).abs() < 1e-5);
    assert!(b.contains(offset));
    assert!(!b.contains(offset + 0.25 * Vec3::Y));
    let o = offset + 10. * Vec3::Y;
    let r = b.interval(o, Vec3::NEG_Y, Interval::FORWARD).unwrap();
    assert!((r.start - 9.9).abs() < 1e-5 && (r.end - 10.1).abs() < 1e-5);
    for bad in [
        Mat4::ZERO,
        Mat4::from_scale(Vec3::X),
        Mat4::NAN,
        Mat4::perspective_rh(1., 1., 0.01, 100.),
    ] {
        assert!(Placed::new(shape, bad, Filter::default()).is_err());
    }
    Ok(())
}

#[test]
fn intersection_respects_exclusion_and_empty_include() -> Result<()> {
    let mut w = bevy_ecs::world::World::new();
    let a = w.spawn_empty().id();
    let b = w.spawn_empty().id();
    let mask = Filter {
        include: Some([a, b].into()),
        exclude: [b].into(),
    };
    let near = ClipVolume::behind(2.);
    let far = ClipVolume::new([None, None, Some(-3.)], [None; 3])?;
    let empty = Filter {
        include: Some(HashSet::new()),
        ..Default::default()
    };
    let vis = Visibility::new(vec![
        Placed::new(near, Mat4::IDENTITY, mask)?,
        Placed::new(far, Mat4::IDENTITY, Filter::default())?,
        Placed::new(ClipVolume::behind(4.), Mat4::IDENTITY, empty)?,
    ]);
    let interval = |id| vis.interval(id, Vec3::ZERO, Vec3::NEG_Z, Interval::FORWARD);
    assert_eq!(interval(a), Some(Interval { start: 2., end: 3. }));
    assert_eq!(interval(b), Some(Interval { start: 0., end: 3. }));
    assert!(!vis.contains(a, Vec3::NEG_Z) && vis.contains(b, Vec3::NEG_Z));
    Ok(())
}

#[test]
fn local_plane_matches_camera_fast_path_and_legacy_serialization() -> Result<()> {
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).with_near_clip(1.95)?;
    let shape = ClipVolume::new([None; 3], [None, None, Some(-1.95)])?;
    assert_eq!(shape, cam.clip());
    let b = Placed::new(shape, cam.world_matrix(), Filter::default())?;
    for x in [-0.75, 0., 0.5] {
        let d = cam.rotation() * Vec3::new(x, -0.3, -1.).normalize();
        let t = b.interval(cam.eye(), d, Interval::FORWARD).unwrap().start;
        assert!((t - cam.ray_min(d).unwrap()).abs() < 1e-5);
        assert!((cam.matrix(1.).project_point3(cam.eye() + t * d).z - 1.).abs() < 1e-5);
    }
    let frame = Frame::capture(cam, 1.)?;
    let json = serde_json::to_value(&frame)?;
    assert_eq!(json["near_clip"], serde_json::json!(1.95_f32));
    assert!(json.get("clip").is_none());
    assert_eq!(frame.restore(cam.with_near_clip(8.)?)?.clip(), shape);
    Ok(())
}

#[test]
fn visibility_table_follows_entities_across_dense_and_sparse_slots() -> Result<()> {
    let mut world = bevy_ecs::world::World::new();
    let a = world.spawn_empty().id();
    let b = world.spawn_empty().id();
    let filter = Filter {
        include: Some([a, b].into()),
        exclude: [b].into(),
    };
    let frame = |x| -> Result<Visibility> {
        Ok(Visibility::new(vec![
            Placed::new(ClipVolume::behind(1.), Mat4::IDENTITY, Filter::default())?,
            Placed::new(
                ClipVolume::behind(2.),
                Mat4::from_translation(Vec3::X * x),
                filter.clone(),
            )?,
        ]))
    };
    let source = frame(0.)?;
    let raster = Table::build(&source, 2, [(a, 0), (b, 1)], 256)?;
    let sparse = Table::build(&source, 12, [(b, 3), (a, 9)], 256)?;
    assert_eq!(sparse.at(9).count(), 2);
    assert_eq!(sparse.at(3).count(), 1);
    assert_eq!(sparse.at(7).count(), 0);
    assert!(raster.at(0).eq(sparse.at(9)));
    assert!(raster.at(1).eq(sparse.at(3)));
    let moved = frame(3.)?;
    assert!(source.same_filters(&moved));
    let next = Table::build(&moved, 12, [(b, 3), (a, 9)], 256)?;
    assert_eq!(sparse.spans, next.spans);
    assert_eq!(sparse.refs, next.refs);
    assert!(sparse.at(9).ne(next.at(9)));
    assert!(sparse.at(3).eq(next.at(3)));
    assert!(Table::build(&source, 9, [(a, 9)], 256).is_err());
    assert!(Table::build(&source, 12, [(a, 9)], 191).is_err());
    Ok(())
}

#[test]
fn visibility_table_shared_does_not_expand_or_visit_slots() -> Result<()> {
    let source = Visibility::new(vec![Placed::new(
        ClipVolume::behind(2.),
        Mat4::IDENTITY,
        Filter::default(),
    )?]);
    let slots = std::iter::from_fn(|| panic!("全场框不应读取实例"));
    let table = Table::build(&source, 100_000, slots, 96)?;
    assert_eq!(table.data().map(<[u8]>::len), [8, 4, 96]);
    assert!(table.at(99_999).eq(table.at(0)));
    assert_eq!(table.at(99_999).count(), 1);
    Ok(())
}
