use super::super::Outlines;
use super::*;
use glam::Vec3;

const CUBE: [[f32; 3]; 8] = [
    [-1., -1., -1.],
    [1., -1., -1.],
    [-1., 1., -1.],
    [1., 1., -1.],
    [-1., -1., 1.],
    [1., -1., 1.],
    [-1., 1., 1.],
    [1., 1., 1.],
];
const TRIS: [u32; 36] = [
    0, 1, 3, 3, 2, 0, 4, 6, 7, 7, 5, 4, 0, 2, 6, 6, 4, 0, 1, 5, 7, 7, 3, 1, 0, 4, 5, 5, 1, 0, 2, 3,
    7, 7, 6, 2,
];
fn cube() -> Part<'static> {
    Part {
        world: Mat4::IDENTITY,
        positions: &CUBE,
        indices: &TRIS,
    }
}

#[test]
fn cube_has_no_diagonals_hidden_back_edges_or_raster_images() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("柜体.SVG");
    let report = Outlines.export_svg(&path, [cube()], 35.).unwrap();
    assert_eq!(report.triangles, 12);
    assert_eq!(report.segments, 6 * 4 + 9);
    let xml = std::fs::read_to_string(&path).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let groups = doc
        .descendants()
        .filter(|e| e.has_tag_name("g"))
        .collect::<Vec<_>>();
    assert_eq!(groups.len(), 7);
    for (view, group) in VIEWS.iter().zip(groups) {
        assert_eq!(group.attribute("id"), Some(view.id));
        let lines = group.children().filter(|n| n.has_tag_name("path"));
        assert_eq!(
            lines.count(),
            if view.id == "iso" { 9 } else { 4 },
            "{}",
            view.id
        );
    }
    assert!(!xml.contains("<image"));
    assert!(Outlines.export_svg(&path, [cube()], 35.).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), xml);
    std::fs::write(&path, b"old").unwrap();
    let rayweft_output::Selection::Ready(targets) =
        Target::select(vec![path.clone()], |conflicts| {
            assert_eq!(conflicts, [&path]);
            Ok(rayweft_output::Decision::Replace)
        })
        .unwrap()
    else {
        panic!("缺少覆盖目标")
    };
    let replaced = Outlines.publish_svg(&targets[0], [cube()], 35.).unwrap();
    assert_eq!(replaced.segments, report.segments);
    assert_eq!(std::fs::read_to_string(path).unwrap(), xml);
}

#[test]
fn partial_occlusion_and_depth_crossing_split_edges() {
    let p = |x, y, z| DVec3::new(x, y, z);
    let pts = [p(-1., -1., 1.), p(1., -1., 1.), p(0., 1., 1.)];
    let mut segments = Vec::new();
    // 两种绕序、重复遮挡区间，以及超过叶大小的空间划分。
    let mut tris = vec![[0, 1, 2]; 10];
    tris.push([0, 2, 1]);
    let mut depth = Occluders::new(&pts, &tris);
    depth.visible(p(-1., 0., 0.), p(1., 0., 0.), |a, b| segments.push([a, b]));
    assert_eq!(segments.len(), 2);
    assert!((segments[0][1] - 0.25).abs() < 1e-8 && (segments[1][0] - 0.75).abs() < 1e-8);
    segments.clear();
    depth.visible(p(-0.2, 0., 0.), p(0.2, 0., 2.), |a, b| {
        segments.push([a, b])
    });
    assert_eq!(segments.len(), 1);
    assert!((segments[0][0] - 0.5).abs() < 1e-8 && segments[0][1] == 1.);
}

#[test]
fn joins_uv_seams_across_materials_and_applies_instance_transforms() {
    let part = |indices| Part {
        positions: &CUBE,
        indices,
        world: Mat4::IDENTITY,
    };
    let mesh = Mesh::build([part(&[0, 1, 3]), part(&[0, 2, 3])], 35.).unwrap();
    assert_eq!(mesh.edges.len(), 4);
    let other = Part {
        world: Mat4::from_translation(Vec3::X * 4.),
        ..cube()
    };
    let pair = Mesh::build([cube(), other], 35.).unwrap();
    assert_eq!(pair.points.len(), 16);
    assert_eq!(pair.edges.len(), 24);
    let mut xml = Vec::new();
    let sheet = Sheet::new(&pair);
    assert_eq!(VIEWS[0].draw(&pair, &sheet, &mut xml).unwrap(), 8);
    assert_eq!(VIEWS[2].draw(&pair, &sheet, &mut xml).unwrap(), 4);
}
#[test]
fn shared_strokes_are_merged_but_a_hidden_gap_stays_open() {
    let lines = [
        [[4, -4], [8, -8]],
        [[0, 0], [5, -5]],
        [[8, -8], [9, -9]],
        [[0, 1], [5, -4]],
        [[10, -10], [12, -12]],
        [[4, 1], [4, 7]],
        [[4, 2], [4, 9]],
    ];
    let mut strokes = lines
        .map(|[a, b]| Stroke::new(a, b, symbol::Role::Contour))
        .to_vec();
    symbol::merge(&mut strokes);
    let lines = strokes.iter().map(|s| s.ends).collect::<Vec<_>>();
    assert_eq!(lines.len(), 4);
    assert!(lines.contains(&[[0, 0], [9, -9]]));
    assert!(lines.contains(&[[4, 1], [4, 9]]));
    assert!(lines.contains(&[[10, -10], [12, -12]]));
}

#[test]
fn invalid_or_empty_selection_never_publishes_a_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.svg");
    assert!(Outlines.export_svg(&path, [], 35.).is_err());
    for indices in [&[0, 0, 0][..], &[0, 1], &[0, 1, 8]] {
        assert!(
            Outlines
                .export_svg(&path, [Part { indices, ..cube() }], 35.)
                .is_err()
        );
    }
    assert!(
        Outlines
            .export_svg(
                &path,
                [Part {
                    world: Mat4::NAN,
                    ..cube()
                }],
                35.
            )
            .is_err()
    );
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn shallow_facets_only_emit_their_projected_silhouette() {
    // 单个钝折面：正视时两翼落在公共边两侧；从侧面看则同侧，
    // 此时即便小于折角阈值，脊线也是最外侧的投影轮廓。
    let verts = [[0., -1., 0.1], [0., 1., 0.1], [-1., 0., 0.], [1., 0., 0.]];
    for mirror in [1., -1.] {
        let mesh = Mesh::build(
            [Part {
                world: Mat4::from_scale(Vec3::new(mirror, 1., 1.)),
                positions: &verts,
                indices: &[0, 1, 2, 0, 1, 3],
            }],
            35.,
        )
        .unwrap();
        let sheet = Sheet::new(&mesh);
        let count = |i: usize| VIEWS[i].draw(&mesh, &sheet, &mut Vec::new()).unwrap();
        assert_eq!(count(0), 4, "平缓面内部出现折棱");
        assert_eq!(count(1), 4);
        assert_eq!(count(2), 3, "侧投影轮廓缺边");
        assert_eq!(count(6), 4);
        assert_eq!(count(3), 3);
    }
}

#[test]
fn open_half_drum_does_not_draw_internal_ribs() {
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    for i in 0..=60 {
        let (x, z) = ((i as f32 - 30.) * std::f32::consts::PI / 60.).sin_cos();
        positions.extend([[x, -1., z], [x, 1., z]]);
        if i > 0 {
            let a = (i - 1) * 2;
            indices.extend([a, a + 1, a + 3, a, a + 3, a + 2]);
        }
    }
    let mesh = Mesh::build(
        [Part {
            world: Mat4::IDENTITY,
            positions: &positions,
            indices: &indices,
        }],
        35.,
    )
    .unwrap();
    let sheet = Sheet::new(&mesh);
    for view in &VIEWS[..4] {
        assert_eq!(view.draw(&mesh, &sheet, &mut Vec::new()).unwrap(), 4);
    }
}
