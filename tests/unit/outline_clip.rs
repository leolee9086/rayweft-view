use super::*;
use crate::clipping::{ClipVolume, Filter, Placed, Visibility};
use crate::preview::{Affected, Mesh, readback};

#[test]
#[ignore = "需要 GPU，逐像素验证遮挡与选中深度共享裁剪"]
fn outline_clip_pixels() -> anyhow::Result<()> {
    let gpu = device::open(Workload::Raster, None, |_| {})?;
    let pipelines = device::pipelines(&gpu);
    let (d, q) = (&gpu.device, &gpu.queue);
    let format = w::TextureFormat::Rgba8UnormSrgb;
    let preview = Preview::new(&pipelines, q, format);
    let size = [192, 192];
    let extent = w::Extent3d {
        width: size[0],
        height: size[1],
        depth_or_array_layers: 1,
    };
    let target = d.create_texture(&w::TextureDescriptor {
        label: Some("clip pixels"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: w::TextureDimension::D2,
        format,
        usage: w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color = target.create_view(&Default::default());
    let depth = Preview::depth(d, extent);
    let camera = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).look_at(Vec3::ZERO, Vec3::NEG_Z)?;
    preview.update_camera(q, camera.matrix(1.));
    // 同一方片的两个实例：墙距眼点 2 米，选中物 3 米。墙足够大，盖住整个选中物。
    let mut world = World::new();
    let xy = [
        [-0.5, -0.5, 0.],
        [0.5, -0.5, 0.],
        [0.5, 0.5, 0.],
        [-0.5, 0.5, 0.],
    ];
    let verts = xy.map(|position| Vertex {
        position,
        color: [0.5; 3],
        uv: [0.; 2],
    });
    let indices = [0, 1, 2, 2, 3, 0];
    let g = Geometry(
        vec![crate::scene::Primitive {
            positions: xy.to_vec(),
            indices: indices.to_vec(),
            normals: vec![],
            uv: vec![],
            image: None,
            color: [0.5; 4],
            material: None,
        }]
        .into(),
    );
    let matrices = [2., 3.].map(|z| Mat4::from_translation(Vec3::NEG_Z * z).to_cols_array_2d());
    let mut mesh = Mesh::upload_parts(
        d,
        &verts,
        &indices,
        &matrices,
        vec![Batch {
            indices: 0..6,
            instances: 0..2,
            image: None,
        }],
    )?;
    let [wall, object] = [0, 1].map(|i| {
        let id = world
            .spawn((
                node(None, 0, Mat4::from_cols_array_2d(&matrices[i])),
                g.clone(),
            ))
            .id();
        mesh.slots.insert(id, (i, matrices[i]));
        id
    });
    let mut meshes = [mesh];
    let mut outline = Outline::default();
    let only = |id| Filter {
        include: Some([id].into()),
        ..Default::default()
    };
    let remove = |id| Placed::new(ClipVolume::behind(4.), Mat4::IDENTITY, only(id));
    let open = Visibility::new(vec![remove(wall)?]);
    let both = Visibility::new(vec![remove(wall)?, remove(object)?]);
    let half = Placed::new(
        ClipVolume::new([Some(0.), None, None], [None; 3])?,
        Mat4::IDENTITY,
        only(object),
    )?;
    let section = Visibility::new(vec![remove(wall)?, half]);
    let ink = std::cell::Cell::new(Ink::Selection);
    let mut draw = |vis: Option<&Visibility>, show: bool| -> anyhow::Result<_> {
        let mut changes = Vec::new();
        meshes[0].sync_visibility(d, q, &preview, vis, |id| {
            changes.push(id);
            outline.visibility_changed(id);
        })?;
        outline.sync(1, &Trees, &mut world, std::iter::once(object), &meshes);
        let mut encoder = d.create_command_encoder(&Default::default());
        preview.draw_all(&mut encoder, &color, &depth, &meshes);
        if show {
            outline.draw(
                Scene {
                    pipelines: &pipelines,
                    queue: q,
                    preview: &preview,
                    meshes: &meshes,
                    format,
                    size,
                    camera,
                    style: Style {
                        ink: ink.get(),
                        ..Default::default()
                    },
                },
                &mut encoder,
                &color,
            );
        }
        let pixels = readback(d, q, encoder, &target)?;
        Ok((
            pixels,
            outline.layer.recordings(),
            changes,
            meshes[0].visibility_bytes(),
        ))
    };
    let diff = |a: &image::RgbaImage, b: &image::RgbaImage| {
        a.pixels().zip(b.pixels()).filter(|(p, q)| p != q).count()
    };
    let (base, _, _, bytes) = draw(None, false)?;
    assert_eq!(bytes, 0);
    let (hidden, counts, _, _) = draw(None, true)?;
    assert_eq!(counts, [1, 1, 1]);
    let through = diff(&base, &hidden);
    assert!(through > 100, "完全遮挡时仍应有选中线");
    assert_eq!(
        hidden.get_pixel(96, 96),
        base.get_pixel(96, 96),
        "不填充选区"
    );
    let (shown, counts, changes, bytes) = draw(Some(&open), true)?;
    assert_eq!(changes, [Affected::Instance(wall)]);
    assert_eq!(counts, [1, 2, 2]);
    let plain = draw(Some(&open), false)?.0;
    assert!(diff(&plain, &base) > 1000);
    let lines = diff(&shown, &plain);
    assert!(lines > 100);
    // 与无遮挡的同一个方片对照：不能多出墙边，遮挡区的橙色强度必须降低。
    let contrast = |image: &image::RgbaImage| {
        image
            .pixels()
            .map(|p| p[0].saturating_sub(p[2]))
            .max()
            .unwrap()
    };
    assert!(hidden.enumerate_pixels().all(|(x, y, p)| {
        p == base.get_pixel(x, y) || shown.get_pixel(x, y) != plain.get_pixel(x, y)
    }));
    assert!(contrast(&hidden) > 35 && contrast(&hidden) < contrast(&shown));
    // 从透显切到严格遮挡只重解一次，提示之间只换色，始终复用两层深度。
    for (tone, channel) in [(Ink::Candidate, 2), (Ink::Include, 1), (Ink::Exclude, 0)] {
        ink.set(tone);
        let (hint, counts, _, _) = draw(Some(&open), true)?;
        assert_eq!(counts, [1, 2, 3]);
        let primary = hint
            .pixels()
            .filter(|p| {
                (0..3).all(|i| i == channel || i16::from(p[channel]) - i16::from(p[i]) > 10)
            })
            .count();
        assert!(primary > 100 && diff(&shown, &hint) > 100);
        eprintln!("{tone:?}: colored={primary} cached={counts:?}");
    }
    ink.set(Ink::Selection);
    assert_eq!(diff(&shown, &draw(Some(&open), true)?.0), 0);
    for _ in 0..4 {
        let (again, counts, changes, _) = draw(Some(&open), true)?;
        assert_eq!(diff(&again, &shown), 0);
        assert!(changes.is_empty());
        assert_eq!(counts, [1, 2, 4]);
    }
    let (cut, counts, changes, _) = draw(Some(&section), true)?;
    assert_eq!(changes, [Affected::Instance(object)]);
    assert_eq!(counts, [2, 2, 5]);
    let half_plain = draw(Some(&section), false)?.0;
    assert_eq!(half_plain.get_pixel(80, 96), plain.get_pixel(0, 0));
    assert_eq!(half_plain.get_pixel(112, 96), plain.get_pixel(112, 96));
    assert_ne!(half_plain.get_pixel(80, 96), half_plain.get_pixel(112, 96));
    assert!((93..100).any(|x| cut.get_pixel(x, 96) != half_plain.get_pixel(x, 96)));
    let (gone, counts, changes, _) = draw(Some(&both), true)?;
    assert_eq!(changes, [Affected::Instance(object)]);
    assert_eq!(counts, [3, 2, 6]);
    assert_eq!(diff(&gone, &draw(Some(&both), false)?.0), 0);
    assert!(gone.pixels().all(|p| p == gone.get_pixel(0, 0)));
    let (again, counts, _, _) = draw(Some(&open), true)?;
    assert_eq!(counts, [4, 2, 7]);
    assert_eq!(diff(&again, &shown), 0);
    ink.set(Ink::Exclude);
    let (restored, counts, _, _) = draw(None, true)?;
    assert_eq!(counts, [4, 3, 8]);
    assert_eq!(diff(&restored, &base), 0);
    for tone in [Ink::Candidate, Ink::Include] {
        ink.set(tone);
        let (hint, same, _, _) = draw(None, true)?;
        assert_eq!(same, counts);
        assert_eq!(diff(&hint, &base), 0, "遮挡时不能透出名单提示");
    }
    ink.set(Ink::Selection);
    let (back, counts, _, _) = draw(None, true)?;
    assert_eq!(counts, [4, 3, 9]);
    assert_eq!(diff(&back, &hidden), 0);
    eprintln!(
        "clip_pixels={lines} hidden={through} visibility_bytes={bytes} recordings={counts:?}"
    );
    Ok(())
}
