use super::*;
use crate::clipping::{ClipVolume, Filter, Placed};
use bevy_ecs::world::World;
use glam::Vec3;

const TRI: [[f32; 3]; 3] = [[0., 0., 0.], [2., 0., 0.], [0., 2., 0.]];

fn part(x: f32, transform: Mat4, filter: Filter) -> Result<Placed> {
    Placed::new(
        ClipVolume::new([Some(x), None, None], [None; 3])?,
        transform,
        filter,
    )
}

fn xy(c: &Corner) -> DVec3 {
    assert!((c.weights.element_sum() - 1.).abs() < 1e-14 && c.weights.min_element() >= 0.);
    DVec3::new(c.weights.y * 2., c.weights.z * 2., 0.)
}

fn integral(p: &[Corner]) -> (f64, Vec<(Face, DVec3, DVec3)>) {
    let mut area = 0.;
    let mut lines = vec![];
    for (a, b) in p.iter().cycle().skip(p.len() - 1).zip(p) {
        let (start, end) = (xy(a), xy(b));
        assert_ne!(start, end);
        area += start.cross(end).z * 0.5;
        if let Some(face) = b.incoming {
            lines.push((face, start, end));
        }
    }
    (area, lines)
}

#[test]
fn clip_slice_sources_and_area_after_later_planes() -> Result<()> {
    let id = World::new().spawn_empty().id();
    let x = part(0.5, Mat4::IDENTITY, Filter::default())?;
    let y = Placed::new(
        ClipVolume::new([None; 3], [None, Some(0.75), None])?,
        Mat4::IDENTITY,
        Filter::default(),
    )?;
    let mut slicer = Visibility::new(vec![x.clone(), y, x]).slicer(id, Mat4::IDENTITY)?;
    let Slice::Cut(p) = slicer.triangle(TRI) else {
        panic!("应保留梯形")
    };
    let (area, lines) = integral(p);
    assert_eq!(area, 0.84375);
    assert_eq!(lines.len(), 2);
    let top = DVec3::new(0.5, 0.75, 0.);
    assert!(lines.contains(&(
        Face {
            volume: 0,
            axis: 0,
            upper: false
        },
        top,
        DVec3::X * 0.5
    )));
    assert!(lines.contains(&(
        Face {
            volume: 1,
            axis: 1,
            upper: true
        },
        DVec3::new(1.25, 0.75, 0.),
        top
    )));
    // 两个面单独都能留下三角形，但合起来只有一条边。
    let lower = part(0.5, Mat4::IDENTITY, Filter::default())?;
    let upper = Placed::new(
        ClipVolume::new([None; 3], [Some(0.5), None, None])?,
        Mat4::IDENTITY,
        Filter::default(),
    )?;
    assert!(matches!(
        Visibility::new(vec![lower, upper])
            .slicer(id, Mat4::IDENTITY)?
            .triangle(TRI),
        Slice::Outside
    ));
    Ok(())
}

#[test]
fn clip_slice_coplanar_contacts_and_vertex() -> Result<()> {
    let id = World::new().spawn_empty().id();
    let mut s = Visibility::new(vec![part(0., Mat4::IDENTITY, Filter::default())?])
        .slicer(id, Mat4::IDENTITY)?;
    assert!(matches!(s.triangle(TRI), Slice::Inside));
    assert!(matches!(
        s.triangle([[0., 0., 0.], [0., 1., 0.], [0., 0., 1.]]),
        Slice::Inside
    ));
    assert!(matches!(
        s.triangle([[0., 0., 0.], [-1., 0., 0.], [0., 1., 0.]]),
        Slice::Outside
    ));
    assert!(matches!(
        s.triangle([[-1., 0., 0.], [-2., 0., 0.], [-1., 1., 0.]]),
        Slice::Outside
    ));
    let Slice::Cut(p) = s.triangle([[0., 0., 0.], [2., 0., 0.], [-2., 1., 0.]]) else {
        panic!("切过原顶点")
    };
    assert_eq!(p.len(), 3);
    let (area, lines) = integral(p);
    assert_eq!(area, 1.); // 重心域恰为一半。
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].2, DVec3::ZERO);
    Ok(())
}

#[test]
fn clip_slice_large_origin_mirror_and_filter() -> Result<()> {
    let mut w = World::new();
    let a = w.spawn_empty().id();
    let b = w.spawn_empty().id();
    let world = Mat4::from_translation(Vec3::splat(1e8));
    let mirror = world * Mat4::from_scale(Vec3::new(-2., 3., 4.));
    let f = Filter {
        include: Some([a, b].into()),
        exclude: [b].into(),
    };
    let v = Visibility::new(vec![part(-0.5, mirror, f)?]);
    assert!(v.slicer(b, world)?.unrestricted());
    let mut s = v.slicer(a, world)?;
    let Slice::Cut(p) = s.triangle(TRI) else {
        panic!("镜像后应保留 x≤1")
    };
    let (area, lines) = integral(p);
    assert_eq!(area, 1.5);
    assert_eq!(lines[0].1, DVec3::X);
    assert_eq!(lines[0].2, DVec3::new(1., 1., 0.));
    Ok(())
}
