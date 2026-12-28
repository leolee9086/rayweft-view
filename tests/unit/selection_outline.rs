use super::*;
use crate::{
    device::{self, Workload},
    extract::Vertex,
    scene::{Geometry, Node},
};
use glam::{Mat4, Vec3};
use rayweft_outline::Region;

#[path = "outline_clip.rs"]
mod clip;

#[test]
fn document_selection_is_independent_of_panel_and_temporary_draw_targets() {
    let mut w = World::new();
    let a = w
        .spawn((node(None, 0, Mat4::IDENTITY), Geometry([].into())))
        .id();
    let b = w
        .spawn((node(None, 1, Mat4::IDENTITY), Geometry([].into())))
        .id();
    let mut o = Outline::default();
    Trees.select(&mut w, a).unwrap();
    o.sync_document(1, &Trees, &mut w, &[]);
    assert_eq!(o.selected, HashSet::from([a]));
    o.sync_instances(
        1,
        &Trees,
        &mut w,
        &std::sync::Arc::new(HashSet::from([b])),
        &[],
    );
    assert_eq!(o.selected, HashSet::from([b]));
    o.sync_document(1, &Trees, &mut w, &[]);
    assert_eq!(o.selected, HashSet::from([a]));
    o.sync(1, &Trees, &mut w, [b].into_iter(), &[]);
    o.sync_document(1, &Trees, &mut w, &[]);
    assert_eq!(o.selected, HashSet::from([a]));
    Trees
        .mark(&mut w, crate::hierarchy::Marks::Toggle(b))
        .unwrap();
    o.sync_document(1, &Trees, &mut w, &[]);
    assert_eq!(o.selected, HashSet::from([a, b]));
    Trees.clear_selection(&mut w);
    o.sync_document(1, &Trees, &mut w, &[]);
    assert!(o.selected.is_empty());
}

fn node(parent: Option<Entity>, source_index: usize, global: Mat4) -> Node {
    Node {
        source_index,
        parent,
        global,
        local: global,
    }
}

#[test]
fn nested_selection_deduplicates_and_invalidates_only_the_changed_layer() {
    let mut w = World::new();
    let root = w.spawn(node(None, 0, Mat4::IDENTITY)).id();
    let mut add = |p, i| {
        w.spawn((node(p, i, Mat4::IDENTITY), Geometry([].into())))
            .id()
    };
    let a = add(Some(root), 1);
    let b = add(Some(a), 2);
    let c = add(None, 3);
    let mut o = Outline::default();
    o.sync(1, &Trees, &mut w, [root, a, b].into_iter(), &[]);
    assert_eq!(o.selected, HashSet::from([a, b]));
    assert!(!o.footprint.stale());
    o.moved(c);
    assert!(!o.footprint.stale());
    o.moved(b);
    assert!(o.footprint.stale());
    o.sync(1, &Trees, &mut w, [root, a, b].into_iter(), &[]);
    assert!(!o.footprint.stale());
    o.sync(1, &Trees, &mut w, [a, b, c].into_iter(), &[]);
    assert_eq!(o.selected, HashSet::from([a, b, c]));
    w.despawn(a);
    o.sync(1, &Trees, &mut w, [a, b, c].into_iter(), &[]);
    assert_eq!(o.selected, HashSet::from([b, c]));
    o.sync(1, &Trees, &mut w, [].into_iter(), &[]);
    assert!(o.selected.is_empty());
}

#[test]
fn filter_hints_never_expand_mesh_children_or_leak_into_selection() {
    let mut w = World::new();
    let a = w
        .spawn((node(None, 0, Mat4::IDENTITY), sample_geometry()))
        .id();
    let b = w
        .spawn((node(Some(a), 1, Mat4::IDENTITY), sample_geometry()))
        .id();
    let mut o = Outline::default();
    let ids = std::sync::Arc::new(HashSet::from([a]));
    for _ in 0..2 {
        o.sync_instances(1, &Trees, &mut w, &ids, &[]);
        assert_eq!(o.selected, *ids);
        o.sync_instances(1, &Trees, &mut w, &ids, &[]);
        assert!(!o.footprint.stale());
        o.sync(1, &Trees, &mut w, [a].into_iter(), &[]);
        assert_eq!(o.selected, HashSet::from([a, b]));
    }
    o.sync_instances(1, &Trees, &mut w, &ids, &[]);
    o.sync(1, &Trees, &mut w, std::iter::empty(), &[]);
    assert!(o.selected.is_empty());
}

fn sample_geometry() -> Geometry {
    Geometry(
        vec![crate::scene::Primitive {
            positions: vec![[-0.5, -0.4, -0.3], [0.5, 0.4, 0.3], [0.5, -0.4, 0.3]],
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

#[test]
fn projected_region_tracks_motion_and_does_not_clip_uncertain_boxes() {
    let mut w = World::new();
    let g = sample_geometry();
    let a = w.spawn((node(None, 0, Mat4::IDENTITY), g.clone())).id();
    let b = w
        .spawn((node(None, 1, Mat4::from_translation(Vec3::X * 1.5)), g))
        .id();
    let size = [513, 309];
    let vp =
        Mat4::perspective_rh(1., 513. / 309., 100., 0.01) * Mat4::from_translation(-Vec3::Z * 4.);
    let full = Region::full(size);
    let mut o = Outline::default();
    let region = |o: &Outline| o.footprint.project(vp, size);
    let sync = |o: &mut Outline, w: &mut World| o.sync(1, &Trees, w, [a].into_iter(), &[]);
    sync(&mut o, &mut w);
    let first = region(&o);
    assert!(first.size[0] < 120 && first.size[0] >= 72 && first.origin[0] > 0);
    assert_eq!(first.origin.map(|v| v % 8), [0; 2]);
    o.moved(b);
    assert_eq!(region(&o), first);
    o.sync(1, &Trees, &mut w, [a, b].into_iter(), &[]);
    assert!(region(&o).size[0] > first.size[0]);
    assert_eq!(w.resource::<crate::scene::bounds::Bounds>().len(), 1);
    for (position, expected) in [
        (Vec3::X * -50., Region::default()),
        (Vec3::Z * 4., full), // 只有一部分越过眼平面，不允许用角点除负数裁线。
        (Vec3::ZERO, first),
    ] {
        w.get_mut::<Node>(a).unwrap().global = Mat4::from_translation(position);
        o.moved(a);
        assert_eq!(region(&o), full);
        sync(&mut o, &mut w);
        assert_eq!(region(&o), expected);
    }
    let c = w
        .spawn((node(None, 2, Mat4::IDENTITY), Geometry([].into())))
        .id();
    o.sync(1, &Trees, &mut w, [a, c].into_iter(), &[]);
    assert_eq!(region(&o), full);
}

#[test]
fn projected_region_contains_sampled_points_after_mirror_and_world_offset() {
    let mut w = World::new();
    let size = [989, 521];
    let mut o = Outline::default();
    let g = sample_geometry();
    let id = w.spawn((node(None, 0, Mat4::IDENTITY), g)).id();
    let mut samples = 0;
    for offset in [0., -2048., 131072.] {
        let vp = Mat4::perspective_rh(1., 989. / 521., 100., 0.01)
            * Mat4::from_translation(Vec3::new(-offset, 0., -4.));
        for i in -9..=9 {
            let t = i as f32 * 0.44;
            let m = Mat4::from_scale_rotation_translation(
                Vec3::new(-0.75, 1.4, 0.5),
                glam::Quat::from_rotation_y(t),
                Vec3::new(offset + t, (t * 0.6).sin(), t.cos()),
            );
            w.get_mut::<Node>(id).unwrap().global = m;
            o.moved(id);
            o.sync(1, &Trees, &mut w, [id].into_iter(), &[]);
            let r = o.footprint.project(vp, size);
            assert_ne!(r, Region::full(size));
            for p in &w.get::<Geometry>(id).unwrap().0[0].positions {
                let n = vp.project_point3(m.transform_point3(Vec3::from(*p)));
                let pixel = [(n.x + 1.) * 494.5, (1. - n.y) * 260.5];
                if n.x.abs() < 1. && n.y.abs() < 1. {
                    samples += 1;
                    for axis in 0..2 {
                        let start = r.origin[axis] as f32;
                        let end = start + r.size[axis] as f32;
                        assert!(start <= (pixel[axis] - 2.).max(0.));
                        assert!(end >= (pixel[axis] + 2.).min(size[axis] as f32));
                    }
                }
            }
        }
    }
    assert!(samples > 100);
}

// 构造可复现的屏幕密集场景：同一立方体网格，100,000 个真实实例。
// 只计选择图层，含 CPU 编码、矩阵更新、提交和队列排空；不当成整机交互帧率。
#[test]
#[ignore = "需要 GPU，输出静帧、单选拖动、全选和镜头运动的选择层摊销"]
fn outline_gpu_cost() -> anyhow::Result<()> {
    let gpu = device::open(Workload::Raster, None, |_| {})?;
    let pipelines = device::pipelines(&gpu);
    let (d, q) = (&gpu.device, &gpu.queue);
    let format = w::TextureFormat::Rgba8UnormSrgb;
    let preview = Preview::new(&pipelines, q, format);
    let vertices = (0..8)
        .map(|i| {
            let side = |s: i32| if i & s == 0 { -0.4 } else { 0.4 };
            Vertex {
                position: [side(1), side(2), side(4)],
                color: [1.; 3],
                uv: [0.; 2],
            }
        })
        .collect::<Vec<_>>();
    let indices = [
        0, 1, 3, 3, 2, 0, 4, 6, 7, 7, 5, 4, 0, 2, 6, 6, 4, 0, 1, 5, 7, 7, 3, 1, 0, 4, 5, 5, 1, 0,
        2, 3, 7, 7, 6, 2,
    ];
    let mut world = World::new();
    let root = world.spawn(node(None, 0, Mat4::IDENTITY)).id();
    let transforms = (0..100_000)
        .map(|i| {
            let v = Vec3::new((i % 400) as f32 - 200., (i / 400) as f32 - 125., 0.);
            Mat4::from_translation(v).to_cols_array_2d()
        })
        .collect::<Vec<_>>();
    let mut mesh = Mesh::upload_parts(
        d,
        &vertices,
        &indices,
        &transforms,
        vec![Batch {
            indices: 0..36,
            instances: 0..100_000,
            image: None,
        }],
    )?;
    // 快照和实体共享同一份几何；不能用空组件测量依赖包围盒的单选路径。
    let g = Geometry(
        vec![crate::scene::Primitive {
            positions: vertices.iter().map(|v| v.position).collect(),
            indices: indices.to_vec(),
            normals: vec![],
            uv: vec![],
            image: None,
            color: [1.; 4],
            material: None,
        }]
        .into(),
    );
    let mut ids = Vec::new();
    for (i, &m) in transforms.iter().enumerate() {
        let id = world
            .spawn((
                node(Some(root), i + 1, Mat4::from_cols_array_2d(&m)),
                g.clone(),
            ))
            .id();
        mesh.slots.insert(id, (i, m));
        ids.push(id);
    }
    use crate::clipping::{ClipVolume, Filter, Placed, Visibility};
    let mut meshes = [mesh];
    let section = |x, filter| -> anyhow::Result<_> {
        let shape = ClipVolume::new([Some(x), None, None], [None; 3])?;
        Ok(Visibility::new(vec![Placed::new(
            shape,
            Mat4::IDENTITY,
            filter,
        )?]))
    };
    let fixed = section(0., Filter::default())?;
    let single = ids[50_200];
    let mut outline = Outline::default();
    let cam = Orbit::fit(Vec3::splat(-200.), Vec3::splat(200.), 1.8)
        .look_at(Vec3::new(20., 30., 325.), Vec3::ZERO)?;
    for size in [[1920, 1080], [3840, 2160]] {
        let color = d
            .create_texture(&w::TextureDescriptor {
                label: Some("outline benchmark"),
                size: w::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: w::TextureDimension::D2,
                format,
                usage: w::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        for (kind, root_id) in [
            ("static", single),
            ("drag", single),
            ("orbit", single),
            ("dense", root),
            ("cut_static", single),
            ("cut_orbit", single),
            ("cut_move", single),
            ("cut_one", single),
        ] {
            let mut frame = |i: u32| -> anyhow::Result<()> {
                let mut camera = cam;
                if kind == "drag" {
                    world.get_mut::<Node>(single).unwrap().global =
                        Mat4::from_translation(Vec3::X * i as f32 * 0.1);
                    meshes[0].update_instances(q, &world, &[single], |id, _| outline.moved(id));
                } else if matches!(kind, "orbit" | "dense" | "cut_orbit") {
                    camera.rotate(i as f32, 0.);
                }
                let moving;
                let vis = match kind {
                    "cut_static" | "cut_orbit" => Some(&fixed),
                    "cut_move" | "cut_one" => {
                        let filter = Filter {
                            include: (kind == "cut_one").then(|| [single].into()),
                            ..Default::default()
                        };
                        moving = section(i as f32 * 0.01, filter)?;
                        Some(&moving)
                    }
                    _ => None,
                };
                meshes[0]
                    .sync_visibility(d, q, &preview, vis, |id| outline.visibility_changed(id))?;
                outline.sync(1, &Trees, &mut world, std::iter::once(root_id), &meshes);
                let mut encoder = d.create_command_encoder(&Default::default());
                outline.draw(
                    Scene {
                        pipelines: &pipelines,
                        queue: q,
                        preview: &preview,
                        meshes: &meshes,
                        format,
                        size,
                        camera,
                        style: Style::default(),
                    },
                    &mut encoder,
                    &color,
                );
                q.submit([encoder.finish()]);
                Ok(())
            };
            for i in 1..=4 {
                frame(i)?;
            }
            d.poll(w::PollType::wait_indefinitely())?;
            let mut ms = Vec::new();
            for k in 0..5 {
                let now = std::time::Instant::now();
                for i in 1..=8 {
                    frame(i + 8 * k)?;
                }
                d.poll(w::PollType::wait_indefinitely())?;
                ms.push(now.elapsed().as_secs_f64() * 1000. / 8.);
            }
            ms.sort_by(f64::total_cmp);
            eprintln!("outline_bytes {size:?} {kind}: {}", outline.bytes());
            eprintln!("visibility_bytes {kind}: {}", meshes[0].visibility_bytes());
            let pixels = u64::from(size[0]) * u64::from(size[1]);
            if kind == "dense" {
                assert_eq!(outline.bytes(), pixels * 38);
            } else {
                assert!(outline.bytes() < pixels * 27);
            }
            eprintln!(
                "selection {size:?} {kind}: median={:.3} ms/frame batches={ms:.3?}",
                ms[2]
            );
        }
    }
    Ok(())
}
