use super::*;
use crate::{
    device::{self, Workload},
    extract::Vertex,
    scene::{Geometry, Node},
};
use glam::{Mat4, Vec3};

#[test]
fn partition_covers_each_instance_once_per_material() {
    let batches = [
        Batch {
            indices: 0..3,
            instances: 2..10,
            image: None,
        },
        Batch {
            indices: 3..6,
            instances: 2..10,
            image: Some(4),
        },
        Batch {
            indices: 6..9,
            instances: 10..11,
            image: None,
        },
    ];
    let selected = vec![6, 3, 5, 9, 1, 10];
    let p = Partition::new(&batches, selected.clone());
    assert_eq!(p.front.len(), 7);
    for src in &batches {
        for i in src.instances.clone() {
            let has = |part: &[Batch]| {
                part.iter()
                    .filter(|b| {
                        b.indices == src.indices && b.image == src.image && b.instances.contains(&i)
                    })
                    .count()
            };
            let take = usize::from(selected.contains(&i));
            assert_eq!((has(&p.front), has(&p.rest)), (take, 1 - take));
        }
    }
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
    o.dirty = Dirty::default();
    o.sync(1, &Trees, &mut w, [root, a, b].into_iter(), &[]);
    assert_eq!(o.dirty, Dirty::default());
    o.moved(b);
    assert!(o.dirty.front && !o.dirty.rest);
    o.moved(c);
    assert_eq!(o.dirty, Dirty::BOTH);
    o.sync(1, &Trees, &mut w, [a, b, c].into_iter(), &[]);
    assert_eq!(o.selected, HashSet::from([a, b, c]));
    w.despawn(a);
    o.sync(1, &Trees, &mut w, [a, b, c].into_iter(), &[]);
    assert_eq!(o.selected, HashSet::from([b, c]));
    o.sync(1, &Trees, &mut w, [].into_iter(), &[]);
    assert!(o.selected.is_empty());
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
    let g = Geometry([].into());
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
    let meshes = [mesh];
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
        ] {
            let mut frame = |i: u32| -> anyhow::Result<()> {
                outline.sync(1, &Trees, &mut world, std::iter::once(root_id), &meshes);
                let mut camera = cam;
                if kind == "drag" {
                    world.get_mut::<Node>(single).unwrap().global =
                        Mat4::from_translation(Vec3::X * i as f32 * 0.1);
                    meshes[0].update_instances(q, &world, &[single], |id, _| outline.moved(id));
                } else if kind != "static" {
                    camera.rotate(i as f32, 0.);
                }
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
            eprintln!(
                "selection {size:?} {kind}: median={:.3} ms/frame batches={ms:.3?}",
                ms[2]
            );
        }
    }
    Ok(())
}
