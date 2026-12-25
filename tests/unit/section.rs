use super::*;
use crate::{
    camera::{ClipSet, Orbit},
    clipping::{ClipVolume, Filter, Placed},
    scene::Primitive,
    transforms::{
        Transforms,
        clips::{self, Clip},
    },
};
use glam::{Mat4, Quat};

#[path = "section_bindings.rs"]
mod bindings;
#[path = "section_target.rs"]
mod targets;

const FACE: Face = Face {
    volume: 0,
    axis: 2,
    upper: false,
};
fn document() -> Document {
    Document {
        render_asset: None,
        images: Default::default(),
        world: Default::default(),
    }
}

fn spawn(doc: &mut Document, mesh: Geometry, global: Mat4) -> Entity {
    doc.world
        .spawn((
            Node {
                source_index: 0,
                parent: None,
                local: global,
                global,
            },
            mesh,
        ))
        .id()
}

fn primitive(positions: Vec<[f32; 3]>) -> Primitive {
    Primitive {
        indices: (0..positions.len() as u32).collect(),
        positions,
        normals: vec![],
        uv: vec![],
        image: None,
        material: None,
        color: [1.; 4],
    }
}

// 四面墙分开建图元，三角形不共享顶点号，模拟材质边界和 UV 接缝。
fn walls(r: f32) -> Vec<Primitive> {
    let corners = [[-r, -r], [r, -r], [r, r], [-r, r]];
    (0..4)
        .map(|i| {
            let ([x, y], [u, v]) = (corners[i], corners[(i + 1) % 4]);
            let (a, b, c, d) = ([x, y, -1.], [u, v, -1.], [u, v, 2.], [x, y, 2.]);
            primitive(vec![a, b, c, c, d, a])
        })
        .collect()
}

fn plane(z: f32, upper: bool) -> Result<ClipVolume> {
    let half = [None, None, Some(z)];
    if upper {
        ClipVolume::new([None; 3], half)
    } else {
        ClipVolume::new(half, [None; 3])
    }
}

fn scope() -> Result<Visibility> {
    Ok(Visibility::new(vec![Placed::new(
        plane(0., false)?,
        Mat4::IDENTITY,
        Filter::default(),
    )?]))
}

fn area(part: &Instance) -> f64 {
    let signed = |ring: &Vec<Point>| {
        ring.iter()
            .zip(ring.iter().cycle().skip(1))
            .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
            .sum::<f64>()
            * 0.5
    };
    part.regions
        .iter()
        .map(|polygon| polygon.iter().map(signed).sum::<f64>().abs())
        .sum()
}

#[test]
fn holes_islands_and_primitive_seams_are_local_to_an_instance() -> Result<()> {
    let mut doc = document();
    let mesh = Geometry([walls(3.), walls(2.), walls(1.)].concat().into());
    let first = spawn(&mut doc, mesh.clone(), Mat4::IDENTITY);
    let second = spawn(&mut doc, mesh, Mat4::IDENTITY);
    let out = doc.section_in(&scope()?, FACE)?;
    assert_eq!(out.instances.len(), 2);
    assert_ne!(out.instances[0].entity, out.instances[1].entity);
    for part in &out.instances {
        assert!([first, second].contains(&part.entity));
        assert!(part.lines.is_empty());
        assert_eq!(part.regions.len(), 2);
        assert_eq!(part.regions.iter().map(Vec::len).sum::<usize>(), 3);
        assert!((area(part) - 24.).abs() < 1e-10);
    }
    Ok(())
}

#[test]
fn pattern_pick_hits_an_island_not_its_hole_or_an_overlapping_instance() -> Result<()> {
    let mut doc = document();
    let mesh = Geometry([walls(3.), walls(2.), walls(1.)].concat().into());
    let id = spawn(&mut doc, mesh.clone(), Mat4::IDENTITY);
    let section = doc.section_in(&scope()?, FACE)?;
    let island = section.region_at([0., 0.])?;
    let shell = section.region_at([2.5, 0.])?;
    assert_eq!(island.entity, id);
    assert_ne!(island, shell);
    for pt in [
        [1.5, 0.],
        [2., 0.],
        [0., 3.],
        [3., 3.],
        [4., 0.],
        [f64::NAN, 0.],
    ] {
        assert!(section.region_at(pt).is_err(), "{pt:?}");
    }
    let p = Pattern::parse("*岛\n0,0,250,0,500", None, None)?;
    let mut svg = vec![];
    let result = section.write_pattern_svg(&mut svg, &p, Some([0., 0.]))?;
    let hatch = result.hatch.unwrap();
    assert_eq!((hatch.regions, hatch.strokes, hatch.dots), (1, 4, 0));
    let text = String::from_utf8(svg)?;
    let xml = roxmltree::Document::parse(&text)?;
    let mask = xml
        .descendants()
        .find(|n| n.has_attribute("clip-rule"))
        .unwrap();
    assert_eq!(mask.attribute("d").unwrap().matches('Z').count(), 1);
    let p = Pattern::parse("*空白\n0,0,5,0,10", None, Some(1.))?;
    assert!(section.write_pattern_svg(Vec::new(), &p, None).is_err());
    spawn(&mut doc, mesh, Mat4::IDENTITY);
    assert!(
        doc.section_in(&scope()?, FACE)?
            .region_at([0., 0.])
            .is_err()
    );
    Ok(())
}

#[test]
fn dos_end_marks_only_at_the_end_of_the_library() -> Result<()> {
    let text = "*旧库\r\n0,0,0,0,50";
    let expected = Pattern::parse(text, None, None)?;
    for tail in [
        "\x1a",
        "\r\n\x1a\r\n",
        "\x1a\x1a",
        "\r\n\x1a\r\n\x1a",
        "\r\n*",
        "\n  *  \n\x1a",
    ] {
        let library = format!("{text}{tail}");
        assert_eq!(Pattern::names(&library)?, ["旧库"]);
        assert_eq!(Pattern::parse(&library, Some("旧库"), None)?, expected);
    }
    assert!(Pattern::parse(&format!("{text}\n*\n90,0,0,0,80"), None, None).is_err());
    assert!(Pattern::parse(&format!("{text}*"), None, None).is_err());
    let interior = format!("{text}\r\n\x1a\r\n*另一个\r\n90,0,0,0,80");
    assert_eq!(Pattern::names(&interior)?, ["旧库", "另一个"]);
    assert!(Pattern::parse(&interior, Some("旧库"), None).is_err());
    assert_eq!(
        Pattern::parse(&interior, Some("另一个"), None)?.name(),
        "另一个"
    );
    assert!(Pattern::parse("*错\n0,0,0,0,5.0.0\x1a", None, None).is_err());
    Ok(())
}

#[test]
fn small_window_inside_solid_and_strip_splitting_hole() -> Result<()> {
    let mut doc = document();
    spawn(&mut doc, Geometry(walls(3.).into()), Mat4::IDENTITY);
    spawn(
        &mut doc,
        Geometry([walls(3.), walls(1.)].concat().into()),
        Mat4::IDENTITY,
    );
    let clip = |doc: &mut Document, y: f32| -> Result<Section> {
        let shape = ClipVolume::new([Some(-0.25), Some(-y), None], [Some(0.25), Some(y), None])?;
        let window = Placed::new(shape, Mat4::IDENTITY, Filter::default())?;
        doc.section_in(
            &Visibility::new(vec![scope()?.boxes()[0].clone(), window]),
            FACE,
        )
    };
    let only = clip(&mut doc, 0.5)?;
    assert_eq!(only.instances.len(), 1);
    assert!((area(&only.instances[0]) - 0.5).abs() < 1e-12);
    let strip = clip(&mut doc, 5.)?;
    assert_eq!(strip.instances.len(), 2);
    let split = strip
        .instances
        .iter()
        .find(|p| p.regions.len() == 2)
        .unwrap();
    assert!((area(split) - 2.).abs() < 1e-12);
    assert!(split.regions.iter().all(|p| p.len() == 1));
    Ok(())
}

#[test]
fn grazing_faces_original_edges_and_open_branches() -> Result<()> {
    let mut doc = document();
    let a = [0., 0., 0.];
    let b = [1., 0., -0.];
    let c = [1., 1., 0.];
    let up = [0., 0., 1.];
    let down = [0., 0., -1.];
    // 共面三角形、相切、共线退化和两边都在保留侧的棱都没有截线。
    let touch = primitive(vec![a, b, c, a, b, up, b, a, [0., 1., 1.], down, a, up]);
    spawn(&mut doc, Geometry(vec![touch].into()), Mat4::IDENTITY);
    assert!(doc.section_in(&scope()?, FACE)?.instances.is_empty());
    let mut edges = Vec::new();
    for [p, q] in [[a, b], [b, c], [c, a], [a, [-1., 0., 0.]]] {
        edges.extend([p, q, up, q, p, down]);
    }
    let id = spawn(
        &mut doc,
        Geometry(vec![primitive(edges)].into()),
        Mat4::IDENTITY,
    );
    let out = doc.section_in(&scope()?, FACE)?;
    assert_eq!(out.instances.len(), 1);
    let part = &out.instances[0];
    assert_eq!(part.entity, id);
    // 附着支线不应使三角形失去可填性，线本身仍然独立导出。
    assert_eq!((part.lines.len(), part.branches), (1, 1));
    assert!((area(part) - 0.5).abs() < 1e-10);
    Ok(())
}

#[test]
fn closes_a_subpixel_seam_without_joining_instances() -> Result<()> {
    let mut doc = document();
    let mut parts = walls(1.);
    let mut last = parts.pop().unwrap();
    for v in &mut last.positions {
        if v[1] < 0. {
            v[1] = (-1.0_f32).next_up();
        }
    }
    let pose = Mat4::from_scale(Vec3::splat(1e-5));
    spawn(
        &mut doc,
        Geometry([parts.clone(), vec![last.clone()]].concat().into()),
        pose,
    );
    spawn(&mut doc, Geometry(parts.into()), pose);
    spawn(&mut doc, Geometry(vec![last].into()), pose);
    let out = doc.section_in(&scope()?, FACE)?;
    assert_eq!(out.instances.len(), 3);
    assert_eq!(
        out.instances
            .iter()
            .filter(|p| p.regions.len() == 1)
            .count(),
        1
    );
    assert_eq!(
        out.instances.iter().filter(|p| !p.lines.is_empty()).count(),
        2
    );
    Ok(())
}

#[test]
fn visual_closure_keeps_a_hole_but_refuses_a_real_opening() -> Result<()> {
    for (gap, expected) in [(0.00015, true), (0.002, false)] {
        let mut doc = document();
        let mut parts = walls(1.);
        for p in &mut parts.last_mut().unwrap().positions {
            if p[1] < 0. {
                p[1] += gap;
            }
        }
        if expected {
            parts.extend(walls(0.5));
        }
        spawn(&mut doc, Geometry(parts.into()), Mat4::IDENTITY);
        let cut = doc.section_in(&scope()?, FACE)?;
        assert_eq!(cut.region_at([0.75, 0.]).is_ok(), expected);
        assert!(cut.region_at([0., 0.]).is_err());
        if expected {
            assert!((area(&cut.instances[0]) - 3.).abs() < 1e-9);
        } else {
            assert!(cut.instances[0].regions.is_empty());
        }
    }
    Ok(())
}

#[test]
fn two_ends_in_one_grid_cell_are_not_ambiguous_but_three_are() {
    for third in [false, true] {
        let mut g = Graph::default();
        let gap = 0.0001;
        let corners = [[0., 0.], [2., 0.], [2., 2.], [0., 2.], [0., gap]];
        let p = |[x, y]: [f64; 2]| DVec3::new(x, y, 0.);
        for &[a, b] in corners.array_windows::<2>() {
            g.add([p(a), p(b)], None);
        }
        if third {
            g.add([p([gap, 0.]), p([gap, 0.5])], None);
        }
        let out = g.paths(|v| v.truncate().to_array(), &[]);
        assert_eq!(out.loops.len(), usize::from(!third));
    }
}

#[test]
fn inner_ring_with_a_bridge_stays_a_hole_and_keeps_the_bridge() {
    let mut graph = Graph::default();
    let p = |x, y| DVec3::new(x, y, 0.);
    for r in [1., 2.] {
        let points = [p(-r, -r), p(r, -r), p(r, r), p(-r, r), p(-r, -r)];
        for &edge in points.array_windows::<2>() {
            graph.add(edge, None);
        }
    }
    graph.add([p(1., 0.), p(2., 0.)], None);
    let out = graph.paths(|p| p.truncate().to_array(), &[]);
    let filled = regions(&out.loops, &[]);
    assert_eq!(out.lines.len(), 1);
    assert_eq!(filled.len(), 1);
    assert_eq!(filled[0].len(), 2);
}

#[test]
fn visually_enclosed_by_crossing_lines_and_duplicate_seams() -> Result<()> {
    let mut graph = Graph::default();
    for r in [-1., 1.] {
        graph.add([DVec3::new(r, -2., 0.), DVec3::new(r, 2., 0.)], None);
        graph.add([DVec3::new(-2., r, 0.), DVec3::new(2., r, 0.)], None);
    }
    graph.add([DVec3::new(1., 0., 0.), DVec3::new(1., 1., 0.)], None);
    let out = graph.paths(|p| p.truncate().to_array(), &[]);
    assert_eq!(out.lines.len(), 8);
    let filled = regions(&out.loops, &[]);
    assert_eq!(filled.len(), 1);
    assert_eq!(filled[0][0].len(), 4);
    Ok(())
}

#[test]
fn duplicate_opposite_and_adjacent_planes_on_rotated_boxes() -> Result<()> {
    let mut doc = document();
    let pose = Mat4::from_scale_rotation_translation(
        Vec3::new(-2., 3., 0.5),
        Quat::from_euler(glam::EulerRot::XYZ, 0.37, 0.79, -0.18),
        Vec3::splat(1e8),
    );
    spawn(&mut doc, Geometry(walls(1.).into()), pose);
    for bound in [0.3f32, -0.75, 1e-12] {
        let placed = |z, upper| Placed::new(plane(z, upper)?, pose, Filter::default());
        let a = placed(bound, false)?;
        for (b, visible) in [
            (a.clone(), true),
            (placed(bound, true)?, false),
            (placed(bound.next_up(), true)?, true),
            (placed(bound.next_up(), false)?, false),
        ] {
            let out = doc.section_in(&Visibility::new(vec![a.clone(), b]), FACE)?;
            assert_eq!(
                !out.instances.is_empty(),
                visible,
                "重复或相邻的框面：{bound}"
            );
            if visible {
                assert!((area(&out.instances[0]) - 24.).abs() < 1e-4);
                let frame = out.frame;
                assert!((frame.u.cross(frame.v) - frame.outward).length() < 1e-12);
                let origin = frame.world([0., 0.]);
                assert!(origin.distance(pose.w_axis.truncate().as_dvec3()) < 1.);
            }
        }
    }
    Ok(())
}

#[test]
fn shot_filters_and_lens_are_read_only_and_parked_nodes_disappear() -> Result<()> {
    let mut doc = document();
    let mesh = Geometry(walls(1.).into());
    let a = spawn(&mut doc, mesh.clone(), Mat4::IDENTITY);
    let b = spawn(&mut doc, mesh, Mat4::IDENTITY);
    let mut mount = |shape, filter| {
        Transforms
            .create_clip(
                &mut doc.world,
                "切面",
                Mat4::IDENTITY,
                Clip {
                    shape,
                    enabled: true,
                    filter: Arc::new(filter),
                },
                |_, _| Ok(()),
            )
            .map(|(id, ())| id)
    };
    let face = mount(
        plane(0., false)?,
        Filter {
            include: Some([a, b].into()),
            exclude: [b].into(),
        },
    )?;
    mount(
        ClipVolume::new([Some(0.), None, None], [None; 3])?,
        Filter::default(),
    )?;
    let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.);
    doc.views_mut().remember(cam, 1.)?;
    let only = ClipSet::only(&doc.world, vec![face])?;
    clips::select(&mut doc.world, only)?;
    doc.views_mut().remember(cam, 1.)?;
    doc.views_mut()
        .remember(cam.with_near_clip(0.25)?.with_vertical_fov(60.)?, 2.)?;
    let empty = ClipSet::empty(&doc.world);
    clips::select(&mut doc.world, empty.clone())?;
    assert!(doc.section(None, FACE).is_err());
    assert!(doc.section(Some(0), FACE).is_err());
    assert!(
        doc.section(
            Some(2),
            Face {
                upper: true,
                ..FACE
            }
        )
        .is_err()
    );
    assert!(doc.section(Some(2), Face { axis: 3, ..FACE }).is_err());
    let slot = clips::choices(&mut doc.world)
        .iter()
        .position(|p| p.0 == face)
        .unwrap();
    let half = doc.section(
        Some(1),
        Face {
            volume: slot,
            ..FACE
        },
    )?;
    assert_eq!(half.instances.len(), 1);
    assert_eq!(half.instances[0].entity, a);
    assert!((area(&half.instances[0]) - 2.).abs() < 1e-12);
    let full = doc.section(Some(2), FACE)?;
    let other = doc.section(Some(3), FACE)?;
    assert_eq!(full.instances[0].regions, other.instances[0].regions);
    let pat = Pattern::parse("*镜头\n35,0,0,34,234,61,-42,0,-13", None, None)?;
    let mut first = Vec::new();
    let mut second = Vec::new();
    full.write_pattern_svg(&mut first, &pat, None)?;
    other.write_pattern_svg(&mut second, &pat, None)?;
    assert_eq!(first, second);
    assert!((area(&full.instances[0]) - 4.).abs() < 1e-12);
    assert_eq!(doc.views().current_clips(), &empty);
    assert!(doc.shot_visibility(None)?.unwrap().is_empty());
    Transforms.delete_branch(&mut doc.world, a, |_, _| Ok(()))?;
    assert!(doc.section(Some(2), FACE)?.instances.is_empty());
    Transforms.replay_with(&mut doc.world, false, |_, _| Ok(()))?;
    assert_eq!(
        doc.section(Some(2), FACE)?.instances[0].regions,
        full.instances[0].regions
    );
    Ok(())
}

#[test]
fn parallel_limits_never_consume_an_adjacent_float_gap() -> Result<()> {
    let id = document().world.spawn_empty().id();
    // 只比较解析平面；不让网格或线网误差掩盖相反面相触。
    for i in 1..=90 {
        let t = i as f32 * 0.071;
        let pose = Mat4::from_scale_rotation_translation(
            Vec3::new(-2., 3., 0.5),
            Quat::from_euler(glam::EulerRot::XYZ, t, 0.3 * t, 0.11 - t),
            Vec3::splat(1e8),
        );
        for z in [0.375f32, -0.875, 1e-20] {
            let placed = |z, upper| Placed::new(plane(z, upper)?, pose, Filter::default());
            let a = placed(z, false)?;
            for (b, visible) in [
                (a.clone(), true),
                (placed(z, true)?, false),
                (placed(z.next_up(), true)?, true),
                (placed(z.next_up(), false)?, false),
            ] {
                let scope = Visibility::new(vec![a.clone(), b]);
                let frame = Frame::new(&scope, FACE)?;
                assert_eq!(
                    frame.limits(&scope, id).is_some(),
                    visible,
                    "旋转 {i}，偏移 {z}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn refuses_invalid_mesh_but_does_not_validate_excluded_sources() -> Result<()> {
    for bad_index in [false, true] {
        let mut doc = document();
        let mut p = walls(1.).pop().unwrap();
        if bad_index {
            p.indices[0] = u32::MAX;
        } else {
            p.positions[0][1] = f32::NAN;
        }
        let bad = spawn(&mut doc, Geometry(vec![p].into()), Mat4::IDENTITY);
        spawn(&mut doc, Geometry(walls(1.).into()), Mat4::IDENTITY);
        assert!(doc.section_in(&scope()?, FACE).is_err());
        let filter = Filter {
            exclude: [bad].into(),
            ..Default::default()
        };
        let keep = Visibility::new(vec![Placed::new(
            plane(0., false)?,
            Mat4::IDENTITY,
            filter,
        )?]);
        assert_eq!(doc.section_in(&keep, FACE)?.instances.len(), 1);
    }
    Ok(())
}
