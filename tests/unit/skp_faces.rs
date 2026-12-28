//! faces::build 的针对性测试：三角化方向、内洞、非凸、前后材质、贴图坐标、平滑与隐藏。
use super::*;
use skpwright::{Color, Transform};

/// 记录 slot 闭包收到的 (材质, 双面)，每个组合一个槽位。
#[derive(Default)]
struct Slots(Vec<(Option<MaterialId>, bool)>);

impl Slots {
    fn slot(&mut self, material: Option<MaterialId>, double: bool) -> anyhow::Result<usize> {
        if let Some(i) = self
            .0
            .iter()
            .position(|&(m, d)| m == material && d == double)
        {
            return Ok(i);
        }
        self.0.push((material, double));
        Ok(self.0.len() - 1)
    }
}

fn build_root(
    model: &Model,
    inherited: Option<MaterialId>,
) -> (Vec<Part>, Vec<(Option<MaterialId>, bool)>) {
    let mut slots = Slots::default();
    let parts = build(model, Entities::Root, inherited, &mut |m, d| {
        slots.slot(m, d)
    })
    .unwrap();
    (parts, slots.0)
}

/// 一个 2×1 英寸的水平矩形，法线 +Z。
fn square(x: f64, y: f64) -> [[f64; 3]; 4] {
    [
        [x, y, 0.0],
        [x + 2.0, y, 0.0],
        [x + 2.0, y + 1.0, 0.0],
        [x, y + 1.0, 0.0],
    ]
}

/// 三角形的几何法线，长度是两倍面积。
fn facing(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ]
}

fn triangles(part: &Part) -> Vec<([f32; 3], [f32; 3], [f32; 3])> {
    part.indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| {
            (
                part.positions[t[0] as usize],
                part.positions[t[1] as usize],
                part.positions[t[2] as usize],
            )
        })
        .collect()
}

/// 沿某轴的有向面积之和。
fn area_along(part: &Part, axis: usize) -> f32 {
    triangles(part)
        .iter()
        .map(|&(a, b, c)| facing(a, b, c)[axis] / 2.0)
        .sum()
}

/// 1×1 透明 PNG。
fn png() -> Vec<u8> {
    vec![
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, b'I',
        b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ]
}

#[test]
fn empty_list_returns_no_parts_and_asks_for_no_slots() {
    let model = Model::new();
    let (parts, slots) = build_root(&model, None);
    assert!(parts.is_empty());
    assert!(slots.is_empty());
}

#[test]
fn square_keeps_inches_axis_and_front_winding() {
    let mut model = Model::new();
    model
        .add_face(Entities::Root, &square(0.0, 0.0), &[])
        .unwrap();
    let (parts, slots) = build_root(&model, None);
    assert_eq!(slots, vec![(None, true)]);
    assert_eq!(parts.len(), 1);
    let part = &parts[0];
    assert_eq!(part.slot, 0);
    assert_eq!(
        (part.positions.len(), part.normals.len(), part.uv.len()),
        (4, 4, 4)
    );
    assert_eq!(part.indices.len(), 6);
    let mut corners = part.positions.clone();
    corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(
        corners,
        vec![
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 1.0, 0.0],
        ]
    );
    assert!(part.normals.iter().all(|n| *n == [0.0, 0.0, 1.0]));
    assert!(
        triangles(part)
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] > 0.0)
    );
    assert!((area_along(part, 2) - 2.0).abs() < 1e-6);
    assert!(part.uv.iter().all(|uv| *uv == [0.0, 0.0]));
}

#[test]
fn hole_is_cut_out_with_front_winding() {
    let mut model = Model::new();
    let outer = [
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [4.0, 4.0, 0.0],
        [0.0, 4.0, 0.0],
    ];
    let hole = [
        [1.0, 1.0, 0.0],
        [3.0, 1.0, 0.0],
        [3.0, 3.0, 0.0],
        [1.0, 3.0, 0.0],
    ];
    let face = model.add_face(Entities::Root, &outer, &[&hole]).unwrap();
    assert_eq!(model.face(face).unwrap().holes().count(), 1);
    let (parts, _) = build_root(&model, None);
    let part = &parts[0];
    assert_eq!(part.positions.len(), 8);
    assert_eq!(part.indices.len(), 24, "方框带方洞应有 8 个三角形");
    assert!(
        triangles(part)
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] > 0.0)
    );
    assert!((area_along(part, 2) - 12.0).abs() < 1e-4);
    for (a, b, c) in triangles(part) {
        let x = (a[0] + b[0] + c[0]) / 3.0;
        let y = (a[1] + b[1] + c[1]) / 3.0;
        assert!(
            !(x > 1.0 && x < 3.0 && y > 1.0 && y < 3.0),
            "三角形落在洞里：({x}, {y})"
        );
    }
}

#[test]
fn concave_ring_is_triangulated_without_leaving_the_polygon() {
    let mut model = Model::new();
    // L 形，面积 3 + 2 = 5。
    let l = [
        [0.0, 0.0, 0.0],
        [3.0, 0.0, 0.0],
        [3.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
        [1.0, 3.0, 0.0],
        [0.0, 3.0, 0.0],
    ];
    model.add_face(Entities::Root, &l, &[]).unwrap();
    let (parts, _) = build_root(&model, None);
    let part = &parts[0];
    assert_eq!(part.indices.len(), 12, "L 形应有 4 个三角形");
    assert!(
        triangles(part)
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] > 0.0)
    );
    assert!((area_along(part, 2) - 5.0).abs() < 1e-4);
    for (a, b, c) in triangles(part) {
        let x = (a[0] + b[0] + c[0]) / 3.0;
        let y = (a[1] + b[1] + c[1]) / 3.0;
        assert!(
            x <= 1.0 + 1e-5 || y <= 1.0 + 1e-5,
            "三角形跑出 L 形：({x}, {y})"
        );
    }
}

#[test]
fn different_materials_on_both_sides_make_two_single_sided_parts() {
    let mut model = Model::new();
    let face = model
        .add_face(Entities::Root, &square(0.0, 0.0), &[])
        .unwrap();
    let red = model
        .add_material("Red", Color::new(255, 0, 0, 255))
        .unwrap();
    let blue = model
        .add_material("Blue", Color::new(0, 0, 255, 255))
        .unwrap();
    {
        let mut paint = model.face_mut(face).unwrap();
        paint.set_front_material(Some(red)).unwrap();
        paint.set_back_material(Some(blue)).unwrap();
    }
    let (parts, slots) = build_root(&model, None);
    assert_eq!(slots, vec![(Some(red), false), (Some(blue), false)]);
    assert_eq!(parts.len(), 2);
    let (front, back) = (&parts[0], &parts[1]);
    assert_eq!((front.slot, back.slot), (0, 1));
    assert!(front.normals.iter().all(|n| *n == [0.0, 0.0, 1.0]));
    assert!(
        triangles(front)
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] > 0.0)
    );
    assert!(back.normals.iter().all(|n| *n == [0.0, 0.0, -1.0]));
    assert!(
        triangles(back)
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] < 0.0)
    );
    assert!((area_along(front, 2) - 2.0).abs() < 1e-6);
    assert!((area_along(back, 2) + 2.0).abs() < 1e-6);
}

#[test]
fn one_painted_side_is_a_double_sided_part() {
    let mut model = Model::new();
    let face = model
        .add_face(Entities::Root, &square(0.0, 0.0), &[])
        .unwrap();
    let red = model
        .add_material("Red", Color::new(255, 0, 0, 255))
        .unwrap();
    model
        .face_mut(face)
        .unwrap()
        .set_front_material(Some(red))
        .unwrap();
    let (parts, slots) = build_root(&model, None);
    assert_eq!(slots, vec![(Some(red), true)]);
    assert_eq!(parts.len(), 1);
    assert!(
        triangles(&parts[0])
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] > 0.0)
    );

    // 只有背面时按背面朝向输出，仍是双面批次。
    let mut model = Model::new();
    let face = model
        .add_face(Entities::Root, &square(0.0, 0.0), &[])
        .unwrap();
    let blue = model
        .add_material("Blue", Color::new(0, 0, 255, 255))
        .unwrap();
    model
        .face_mut(face)
        .unwrap()
        .set_back_material(Some(blue))
        .unwrap();
    let (parts, slots) = build_root(&model, None);
    assert_eq!(slots, vec![(Some(blue), true)]);
    assert!(parts[0].normals.iter().all(|n| *n == [0.0, 0.0, -1.0]));
    assert!(
        triangles(&parts[0])
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] < 0.0)
    );
}

#[test]
fn inherited_material_fills_unpainted_sides() {
    let mut model = Model::new();
    let face = model
        .add_face(Entities::Root, &square(0.0, 0.0), &[])
        .unwrap();
    let inherited = model
        .add_material("Inherited", Color::new(10, 20, 30, 255))
        .unwrap();
    let red = model
        .add_material("Red", Color::new(255, 0, 0, 255))
        .unwrap();
    let blue = model
        .add_material("Blue", Color::new(0, 0, 255, 255))
        .unwrap();

    // 两侧都没上色：继承材质，单面双面批次。
    let (parts, slots) = build_root(&model, Some(inherited));
    assert_eq!(slots, vec![(Some(inherited), true)]);
    assert!(parts[0].normals.iter().all(|n| *n == [0.0, 0.0, 1.0]));

    // 正面显式上色、背面空：双面批次用正面材质，不再单独铺继承材质。
    model
        .face_mut(face)
        .unwrap()
        .set_front_material(Some(red))
        .unwrap();
    let (_, slots) = build_root(&model, Some(inherited));
    assert_eq!(slots, vec![(Some(red), true)]);

    // 正面空、背面显式上色：只出背面。
    model
        .face_mut(face)
        .unwrap()
        .set_front_material(None)
        .unwrap();
    model
        .face_mut(face)
        .unwrap()
        .set_back_material(Some(blue))
        .unwrap();
    let (parts, slots) = build_root(&model, Some(inherited));
    assert_eq!(slots, vec![(Some(blue), true)]);
    assert!(
        triangles(&parts[0])
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] < 0.0)
    );

    // 两侧同材质：一个双面批次。
    model
        .face_mut(face)
        .unwrap()
        .set_front_material(Some(blue))
        .unwrap();
    let (parts, slots) = build_root(&model, Some(inherited));
    assert_eq!(slots, vec![(Some(blue), true)]);
    assert_eq!(parts.len(), 1);
}

#[test]
fn textured_uv_is_in_image_row_order() {
    let mut model = Model::new();
    let tex = model
        .add_textured_material("Tex", png(), [4.0, 2.0])
        .unwrap();
    let face = model
        .add_face(
            Entities::Root,
            &[
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [4.0, 2.0, 0.0],
                [0.0, 2.0, 0.0],
            ],
            &[],
        )
        .unwrap();
    model
        .face_mut(face)
        .unwrap()
        .set_front_material(Some(tex))
        .unwrap();
    let (parts, slots) = build_root(&model, None);
    assert_eq!(slots, vec![(Some(tex), true)]);
    let part = &parts[0];
    for (p, uv) in part.positions.iter().zip(&part.uv) {
        // 水平面：面内 u = +X、v = +Y；一次贴图覆盖 4×2 英寸。
        let want = [p[0] / 4.0, 1.0 - p[1] / 2.0];
        assert!(
            (uv[0] - want[0]).abs() < 1e-6 && (uv[1] - want[1]).abs() < 1e-6,
            "{p:?} -> {uv:?}，应为 {want:?}"
        );
    }
    // V 确实翻转了：y=0 的角为 1，y=2 的角为 0。
    assert!(part.uv.iter().any(|uv| (uv[1] - 1.0).abs() < 1e-6));
    assert!(part.uv.iter().any(|uv| uv[1].abs() < 1e-6));
}

#[test]
fn each_side_uses_its_own_texture_scale() {
    let mut model = Model::new();
    let front_tex = model
        .add_textured_material("Front", png(), [4.0, 2.0])
        .unwrap();
    let back_tex = model
        .add_textured_material("Back", png(), [2.0, 4.0])
        .unwrap();
    let face = model
        .add_face(
            Entities::Root,
            &[
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [4.0, 2.0, 0.0],
                [0.0, 2.0, 0.0],
            ],
            &[],
        )
        .unwrap();
    {
        let mut paint = model.face_mut(face).unwrap();
        paint.set_front_material(Some(front_tex)).unwrap();
        paint.set_back_material(Some(back_tex)).unwrap();
    }
    let (parts, slots) = build_root(&model, None);
    assert_eq!(
        slots,
        vec![(Some(front_tex), false), (Some(back_tex), false)]
    );
    for (part, size) in [(&parts[0], [4.0f32, 2.0]), (&parts[1], [2.0, 4.0])] {
        for (p, uv) in part.positions.iter().zip(&part.uv) {
            let want = [p[0] / size[0], 1.0 - p[1] / size[1]];
            assert!(
                (uv[0] - want[0]).abs() < 1e-6 && (uv[1] - want[1]).abs() < 1e-6,
                "{uv:?} != {want:?}"
            );
        }
    }
    assert!(parts[1].normals.iter().all(|n| *n == [0.0, 0.0, -1.0]));
}

#[test]
fn smooth_edge_blends_normals_only_at_its_ends() {
    let mut model = Model::new();
    model
        .add_face(
            Entities::Root,
            &[
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            &[],
        )
        .unwrap();
    model
        .add_face(
            Entities::Root,
            &[
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
                [1.0, 0.0, 1.0],
            ],
            &[],
        )
        .unwrap();
    // 两个面共享的边：(1,0,0)-(1,1,0)。
    let shared: Vec<_> = model
        .edges(Entities::Root)
        .filter(|&e| {
            let ends = model
                .edge(e)
                .unwrap()
                .ends()
                .map(|v| model.point(v).unwrap());
            (ends[0] == [1.0, 0.0, 0.0] && ends[1] == [1.0, 1.0, 0.0])
                || (ends[0] == [1.0, 1.0, 0.0] && ends[1] == [1.0, 0.0, 0.0])
        })
        .collect();
    assert_eq!(shared.len(), 1);

    // 未标记平滑：各自平面法线。
    let (parts, _) = build_root(&model, None);
    assert_eq!(parts.len(), 1);
    let flat: Vec<([f32; 3], [f32; 3])> = parts[0]
        .positions
        .iter()
        .copied()
        .zip(parts[0].normals.iter().copied())
        .collect();
    assert_eq!(flat.len(), 8, "平面法线不同的角不合并");
    let count = |p: [f32; 3], n: [f32; 3]| flat.iter().filter(|&&(a, b)| a == p && b == n).count();
    let up = [0.0, 0.0, 1.0];
    let side = [1.0, 0.0, 0.0];
    assert_eq!(count([0.0, 0.0, 0.0], up), 1);
    assert_eq!(count([0.0, 1.0, 0.0], up), 1);
    assert_eq!(count([1.0, 0.0, 0.0], up), 1);
    assert_eq!(count([1.0, 1.0, 0.0], up), 1);
    assert_eq!(count([1.0, 0.0, 0.0], side), 1);
    assert_eq!(count([1.0, 1.0, 0.0], side), 1);
    assert_eq!(count([1.0, 1.0, 1.0], side), 1);
    assert_eq!(count([1.0, 0.0, 1.0], side), 1);

    // 共享边标为平滑：只有它两端的角取平均。
    model.edge_mut(shared[0]).unwrap().set_smooth(true).unwrap();
    let (parts, _) = build_root(&model, None);
    let part = &parts[0];
    assert_eq!(part.positions.len(), 6, "共享边的两个顶点各复用一次");
    assert_eq!(part.indices.len(), 12);
    let mut blended = 0;
    for (p, n) in part.positions.iter().zip(&part.normals) {
        let on_shared = (p[0] - 1.0).abs() < 1e-6 && p[2] == 0.0;
        if on_shared {
            let want = 0.707_106_77f32;
            assert!(
                (n[0] - want).abs() < 1e-5 && n[1].abs() < 1e-6 && (n[2] - want).abs() < 1e-5,
                "{p:?} -> {n:?}"
            );
            blended += 1;
        } else if p[0] < 0.5 {
            assert_eq!(*n, [0.0, 0.0, 1.0]);
        } else {
            assert_eq!(*n, [1.0, 0.0, 0.0]);
        }
    }
    assert_eq!(blended, 2, "共享边两端各只出现一次");
}

#[test]
fn hidden_faces_and_hidden_layers_are_skipped() {
    let mut model = Model::new();
    model
        .add_face(Entities::Root, &square(0.0, 0.0), &[])
        .unwrap();
    let hidden = model
        .add_face(Entities::Root, &square(10.0, 0.0), &[])
        .unwrap();
    model.face_mut(hidden).unwrap().set_hidden(true).unwrap();
    let layer = model.add_layer("Hidden").unwrap();
    let third = model
        .add_face(Entities::Root, &square(20.0, 0.0), &[])
        .unwrap();
    model.face_mut(third).unwrap().set_layer(layer).unwrap();
    model.layer_mut(layer).unwrap().set_visible(false).unwrap();
    let (parts, _) = build_root(&model, None);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].positions.len(), 4, "只留下可见面");

    // 活动图层即使自身不可见，其上的面仍显示。
    let active = model.active_layer();
    model.layer_mut(active).unwrap().set_visible(false).unwrap();
    let (parts, _) = build_root(&model, None);
    assert_eq!(parts[0].positions.len(), 4);
}

#[test]
fn faces_belong_to_their_own_entity_list() {
    let mut model = Model::new();
    model
        .add_face(Entities::Root, &square(0.0, 0.0), &[])
        .unwrap();
    let (group, _) = model
        .add_group(Entities::Root, "Group", Transform::IDENTITY)
        .unwrap();
    let inside = Entities::Definition(group);
    model.add_face(inside, &square(0.0, 0.0), &[]).unwrap();
    let (root, _) = build_root(&model, None);
    assert_eq!(root.len(), 1);
    assert_eq!(root[0].positions.len(), 4);

    let mut slots = Slots::default();
    let parts = build(&model, inside, None, &mut |m, d| slots.slot(m, d)).unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].positions.len(), 4);
    // 组内坐标就是局部坐标，不加任何矩阵。
    let mut corners = parts[0].positions.clone();
    corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(corners[0], [0.0, 0.0, 0.0]);
    assert_eq!(corners[3], [2.0, 1.0, 0.0]);

    let (empty, _) = model
        .add_group(Entities::Root, "Empty", Transform::IDENTITY)
        .unwrap();
    let parts = build(&model, Entities::Definition(empty), None, &mut |m, d| {
        slots.slot(m, d)
    })
    .unwrap();
    assert!(parts.is_empty());
}

#[test]
fn faces_sharing_a_slot_merge_into_one_part() {
    let mut model = Model::new();
    model
        .add_face(Entities::Root, &square(0.0, 0.0), &[])
        .unwrap();
    model
        .add_face(Entities::Root, &square(10.0, 0.0), &[])
        .unwrap();
    let (parts, slots) = build_root(&model, None);
    assert_eq!(slots, vec![(None, true)]);
    assert_eq!(parts.len(), 1);
    let part = &parts[0];
    assert_eq!(part.positions.len(), 8);
    assert_eq!(part.indices.len(), 12);
    assert!(part.indices.iter().all(|&i| (i as usize) < 8));
    assert!(part.indices.iter().any(|&i| i >= 4), "第二个面的下标带偏移");
    assert!((area_along(part, 2) - 4.0).abs() < 1e-5);
}

#[test]
fn back_facing_face_keeps_its_own_normal() {
    let mut model = Model::new();
    // 从 -Z 看逆时针，法线 -Z。
    model
        .add_face(
            Entities::Root,
            &[
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [2.0, 1.0, 0.0],
                [2.0, 0.0, 0.0],
            ],
            &[],
        )
        .unwrap();
    let (parts, _) = build_root(&model, None);
    assert!(parts[0].normals.iter().all(|n| *n == [0.0, 0.0, -1.0]));
    assert!(
        triangles(&parts[0])
            .iter()
            .all(|&(a, b, c)| facing(a, b, c)[2] < 0.0)
    );
}
