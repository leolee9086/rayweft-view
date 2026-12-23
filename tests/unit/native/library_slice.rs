//! 外部网格测试只从 GLB 导入，不手工填预览 Primitive。手切参考有自己的顶点和三角剖分。
use super::{above, entity};
use crate::{
    camera::Orbit,
    native::Snapshot,
    scene::Document,
    trace::{FrozenScene, Illumination, Trace},
};
use anyhow::{Context, Result};
use glam::{Mat4, Vec3};
use serde_json::json;
use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};
use threert_render::skin::ModelTri;

fn triangles(s: &Snapshot, i: usize) -> Result<Vec<ModelTri>> {
    let r = s.instances[i].3.context("丢失原模型库")?;
    s.libraries.0[r.library].model()?.model().triangles(
        Mat4::IDENTITY,
        Some(&[r.mesh.to_string()]),
        None,
    )
}

// 完整板和独立半板共用材质。下沿从 -1 抬到 0，原 V 取值范围 [0,1] 缩到 [0,0.5]。
// 左侧实例镜像且非均匀缩放。切左侧时右侧同源兄弟应保留完整几何和同一套材质。
fn panels(manual: bool, authored: bool, normal_map: bool) -> Result<Document> {
    let mut bin = vec![];
    let mut views = vec![];
    let mut accessors = vec![];
    let mut meshes = vec![];
    for (bottom, v) in [(-1.0_f32, 1.0_f32), (0., 0.5)] {
        let first = accessors.len();
        let mut floats = |data: &[f32], components: usize| {
            views.push(
                json!({"buffer":0,"byteOffset":bin.len(),"byteLength":std::mem::size_of_val(data)}),
            );
            accessors.push(json!({"bufferView":views.len()-1,"componentType":5126,"count":data.len()/components,"type":format!("VEC{components}")}));
            bin.extend_from_slice(bytemuck::cast_slice(data));
        };
        floats(
            &[
                -1., bottom, 0., 1., bottom, 0., 1., 1., 0., -1., bottom, 0., 1., 1., 0., -1., 1.,
                0.,
            ],
            3,
        );
        floats(&[0., v, 1., v, 1., 0., 0., v, 1., 0., 0., 0.], 2);
        floats(&[0., 0., 1.].repeat(6), 3);
        // 手写切线故意绕法线旋转 90°，材质不能靠重算 UV 切线碰巧过关。
        floats(&[0., 1., 0., -1.].repeat(6), 4);
        accessors[first]["min"] = json!([-1, bottom, 0]);
        accessors[first]["max"] = json!([1, 1, 0]);
        let mut attributes = json!({"POSITION":first,"TEXCOORD_0":first+1,"NORMAL":first+2});
        if authored {
            attributes["TANGENT"] = json!(first + 3);
        }
        meshes.push(json!({"primitives":[{"attributes":attributes,"material":0}]}));
    }
    let mut images = vec![];
    for normal in [false, true] {
        let pixels = image::RgbaImage::from_fn(16, 16, |x, y| {
            if normal {
                image::Rgba([185, 100, 235, 255])
            } else {
                image::Rgba([(25 + x * 14) as u8, (22 + y * 15) as u8, 70, 255])
            }
        });
        let mut data = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut data, image::ImageFormat::Png)?;
        let bytes = data.into_inner();
        views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":bytes.len()}));
        images.push(json!({"bufferView":views.len()-1,"mimeType":"image/png"}));
        bin.extend_from_slice(&bytes);
        bin.resize(bin.len().next_multiple_of(4), 0);
    }
    let mut mat = json!({"name":"双板","doubleSided":true,"pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicFactor":0.1,"roughnessFactor":0.7}});
    if normal_map {
        mat["normalTexture"] = json!({"index":1,"scale":0.95});
    }
    let desc = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":accessors,
        "images":images,"textures":[{"source":0},{"source":1}],"materials":[mat],"meshes":meshes,
        "nodes":[{"mesh":usize::from(manual),"name":"镜像","translation":[-1.2,0,0],"scale":[-0.9,1.4,1]},
                 {"mesh":0,"name":"兄弟","translation":[1.2,0,0],"scale":[0.9,1.4,1]}],
        "scenes":[{"nodes":[0,1]}],"scene":0});
    Document::parse(&crate::fbx::pack(desc, bin)?)
}

fn left(s: &Snapshot) -> usize {
    s.instances
        .iter()
        .position(|i| i.2.as_ref() == "镜像")
        .unwrap()
}

#[test]
fn physical_slice_library_mirrored_tangent_uv_and_two_independent_cuts() -> Result<()> {
    for authored in [false, true] {
        let mut doc = panels(false, authored, true)?;
        let src = doc.active_snapshot().unwrap();
        let i = left(&src);
        let j = 1 - i;
        let stop = AtomicBool::new(false);
        let (half, stats) = src.physical_slice(&doc.world, &above(entity(&src, i), 0.)?, &stop)?;
        assert_eq!(
            (
                stats.changed_instances,
                stats.cut_triangles,
                stats.fragments
            ),
            (1, 2, 3)
        );
        assert_eq!(half.instances[i].1, src.instances[i].1);
        assert!(half.instances[i].1.determinant() < 0.);
        assert_eq!(triangles(&half, j)?, triangles(&src, j)?);
        let host = half.libraries.0[0].model()?;
        let original = src.libraries.0[0].model()?;
        assert!(std::ptr::eq(&host.model().gltf, &original.model().gltf));
        let expected = triangles(&src, i)?[0].tangent.unwrap()[0];
        if authored {
            assert_eq!(expected, (Vec3::Y, -1.));
        } else {
            assert_eq!(expected.0, Vec3::X);
        }
        let mut area = 0.;
        for t in triangles(&half, i)? {
            assert_eq!(t.tangent.unwrap(), [expected; 3]);
            let [a, b, c] = t.p;
            area += (b - a).cross(c - a).z * 0.5;
            for (p, uv) in t.p.into_iter().zip(t.uv) {
                assert!(p.y >= 0.);
                assert_eq!(uv.to_array(), [(p.x + 1.) * 0.5, (1. - p.y) * 0.5]);
            }
        }
        assert_eq!(area, 2.);
        let both = crate::clipping::Visibility::new(vec![crate::clipping::Placed::new(
            crate::clipping::ClipVolume::new([Some(-1.2), None, None], [Some(1.2), None, None])?,
            Mat4::IDENTITY,
            Default::default(),
        )?]);
        let (piece, stats) = src.physical_slice(&doc.world, &both, &stop)?;
        assert_eq!(
            (
                stats.changed_instances,
                stats.cut_triangles,
                stats.fragments
            ),
            (2, 4, 6)
        );
        assert_ne!(
            piece.instances[i].3.unwrap().mesh,
            piece.instances[j].3.unwrap().mesh
        );
        assert_ne!(piece.libraries.0[0].uri()?, host.uri());
        for k in [i, j] {
            for p in triangles(&piece, k)?.iter().flat_map(|t| t.p) {
                assert!(piece.instances[k].1.transform_point3(p).x.abs() <= 1.2);
            }
        }
        assert_eq!(triangles(&half, i)?.len(), 3);
        assert_eq!(triangles(&src, i)?.len(), 2);
    }
    Ok(())
}

// 独立壳共用一个介质材质，切去整个下壳合法。切开任一壳则必须重新检查剩余网格。
fn shells(explicit: bool, separate: bool) -> Result<Document> {
    let mut points = Vec::<[f32; 3]>::new();
    for y in [-2., 1.] {
        let tetra = [[0., y, 0.], [1., y, 0.], [0., y + 1., 0.], [0., y, 1.]];
        points.extend([0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3].map(|i| tetra[i]));
    }
    let mut ext = json!({"KHR_materials_transmission":{"transmissionFactor":1.0},"KHR_materials_volume":{"thicknessFactor":1.0}});
    if explicit {
        ext["RAYWEFT_interior"] =
            json!({"absorption":[0.1,0.3,0.4],"scattering":[0,0,0],"g":0,"priority":4});
    }
    let mut second = json!({"attributes":{"POSITION":1},"material":0});
    if separate {
        second.as_object_mut().unwrap().remove("material");
    }
    let desc = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":288}],"bufferViews":[{"buffer":0,"byteLength":288}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":12,"min":[0,-2,0],"max":[1,-1,1]},
        {"bufferView":0,"byteOffset":144,"componentType":5126,"type":"VEC3","count":12,"min":[0,1,0],"max":[1,2,1]}],
        "materials":[{"name":"体积","extensions":ext,"pbrMetallicRoughness":{"metallicFactor":0,"roughnessFactor":0}}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0},second]}],
        "nodes":[{"mesh":0,"name":"双壳"}],"scenes":[{"nodes":[0]}]});
    Document::parse(&crate::fbx::pack(
        desc,
        bytemuck::cast_slice(&points).to_vec(),
    )?)
}

#[test]
fn physical_slice_library_rechecks_explicit_boundaries_and_warns_on_ordinary_glass() -> Result<()> {
    for explicit in [true, false] {
        let mut doc = shells(explicit, false)?;
        let src = doc.active_snapshot().unwrap();
        let stop = AtomicBool::new(false);
        let cut = |y| src.physical_slice(&doc.world, &above(entity(&src, 0), y)?, &stop);
        if explicit {
            let err = cut(1.5).err().context("开放显式介质应被拒绝")?;
            let message = format!("{err:#}");
            assert!(
                message.contains("双壳")
                    && message.contains("RAYWEFT_interior")
                    && message.contains("开放边界"),
                "{message}"
            );
        } else {
            let (_, stats) = cut(1.5)?;
            assert_eq!(stats.open_transmission_instances, 1);
            let mut recipes = crate::materials::Recipes::new();
            let mut thin = doc.world.resource::<crate::materials::Originals>().0[&0].clone();
            thin.settings.thin = true;
            recipes.insert(0, thin);
            let (_, stats) = src.slice_frozen(&above(entity(&src, 0), 1.5)?, &recipes, &stop)?;
            assert_eq!(stats.open_transmission_instances, 0);
        }
        let (one, stats) = cut(0.)?;
        assert_eq!(
            (
                stats.removed_triangles,
                stats.cut_triangles,
                stats.changed_instances,
                stats.open_transmission_instances
            ),
            (4, 0, 1, 0)
        );
        assert_eq!(triangles(&one, 0)?.len(), 4);
        assert_eq!(triangles(&src, 0)?.len(), 8);
        assert_eq!(cut(3.)?.1.removed_instances, 1);
        assert!(Arc::ptr_eq(&cut(-3.)?.0.instances, &src.instances));
    }
    Ok(())
}

fn photograph(scene: &mut Trace) -> Result<Vec<f32>> {
    for _ in 0..16 {
        scene.core.render(1, |_, _| {});
    }
    let pixels = scene.core.read_hdr()?;
    assert!(pixels.iter().all(|x| x.is_finite()));
    Ok(pixels)
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_slice_library_hardware_manual_texture_and_frozen_edit() -> Result<()> {
    use rayweft_material_api::Edit;
    let mut doc = panels(false, true, true)?;
    let src = doc.active_snapshot().unwrap();
    let id = entity(&src, left(&src));
    let path = Path::new("./双板.glb");
    let size = [256, 128];
    let camera = Orbit::fit(-Vec3::ONE, Vec3::ONE, 2.)
        .look_at(Vec3::Z * 4., Vec3::ZERO)?
        .with_vertical_fov(53.13)?;
    let mut editor = Trace::open_lit(
        crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
        path,
        camera,
        size,
        Some(&src),
        Illumination::Studio,
    )?;
    let stop = AtomicBool::new(false);
    let scope = above(id, 0.)?;
    let open = |editor: &Trace, batch: &FrozenScene| -> Result<Trace> {
        let (scene, stats) = batch
            .evaluate(src.bindings.world, true, Some(&scope), &stop)?
            .open(editor.core.g.for_scene(), camera, size, &stop)?;
        assert_eq!(stats.unwrap().fragments, 3);
        assert_eq!(scene.core.surface_factors().len(), 1);
        // 求值快照已释放，注册应仍可解析。
        let mut keys = std::collections::HashSet::new();
        for o in scene.world.objects.values() {
            if let threert_render::world::Kind::Model { uri, .. } = &o.kind {
                keys.insert(uri.as_str());
            }
        }
        assert_eq!(keys.len(), 1);
        let key = keys.into_iter().next().unwrap();
        assert_ne!(key, src.libraries.0[0].uri()?);
        threert_render::scene::model_gltf(key, Path::new(""))?;
        Ok(scene)
    };
    let full = photograph(&mut editor)?;
    let batch = editor.freeze_scene(&mut doc, path)?;
    let actual = photograph(&mut open(&editor, &batch)?)?;
    let manual = |normal| -> Result<Vec<f32>> {
        let mut hand = panels(true, true, normal)?;
        let input = hand.active_snapshot().unwrap();
        let mut reference = Trace::open_lit(
            editor.core.g.for_scene(),
            path,
            camera,
            size,
            Some(&input),
            Illumination::Studio,
        )?;
        photograph(&mut reference)
    };
    let reference = manual(true)?;
    let flat = manual(false)?;
    let rmse = |a: &[f32], b: &[f32], lo: usize, hi: usize| {
        let mut sum = 0.;
        let mut count = 0;
        for y in 0..128 {
            for x in lo * 3..hi * 3 {
                let i = y * 256 * 3 + x;
                sum += f64::from(a[i] - b[i]).powi(2);
                count += 1;
            }
        }
        (sum / f64::from(count)).sqrt()
    };
    let left = rmse(&actual, &reference, 0, 128);
    let right = rmse(&actual, &reference, 128, 256);
    let loss = rmse(&flat, &reference, 0, 128);
    let keep = rmse(&full, &actual, 128, 256);
    let change = rmse(&full, &actual, 0, 128);
    println!(
        "同源镜像：切侧对手切 {left:.8}，兄弟对手切 {right:.8}，去法线贴图 {loss:.8}，真切前后左 {change:.8} 右 {keep:.8}"
    );
    assert!(change > 0.02 && loss > 0.002);
    assert!(left < loss * 0.1 && right < 0.001 && keep < 0.001);
    let bridge = crate::materials::Bridge::default();
    bridge.start(1, &mut doc.world, &mut editor)?;
    let emit = |power| Edit::Emission(0, [1., 0., 0.], power);
    bridge.execute(1, &mut doc.world, &mut editor, emit(8.))?;
    let locked = editor.freeze_scene(&mut doc, path)?;
    bridge.execute(1, &mut doc.world, &mut editor, emit(2.))?;
    let edited = photograph(&mut open(&editor, &locked)?)?;
    let current = photograph(&mut editor)?;
    let probes = |pixels: &[f32]| {
        [(90, 45), (90, 85), (166, 45), (166, 85)].map(|(x, y)| pixels[(y * 256 + x) * 3])
    };
    let [a, b, c, d] = probes(&edited);
    println!(
        "冻结 8 切左和完整兄弟：{:?}；编辑器 2：{:?}",
        probes(&edited),
        probes(&current)
    );
    assert!(a >= 7.9 && b < 1. && c >= 7.9 && d >= 7.9);
    assert!(probes(&current).iter().all(|&v| (1.9..5.).contains(&v)));
    Ok(())
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_slice_library_removed_slot_and_surviving_default_in_appended_library() -> Result<()> {
    use crate::archive::Contents;
    use rayweft_material_api::{Recipe, Settings};
    let mut doc = super::external_panels()?;
    doc.append(shells(false, true)?)?;
    let recipe = |emission| Recipe {
        settings: Settings {
            emission,
            intensity: 5.,
            double: true,
            ..Default::default()
        },
        ..Default::default()
    };
    doc.world.insert_resource(Contents {
        enabled: true,
        items: vec![
            (2, "体积".into(), recipe([1., 0., 0.])),
            (3, "默认材质".into(), recipe([0., 1., 0.])),
        ],
    });
    let src = doc.active_snapshot().unwrap();
    let i = src
        .instances
        .iter()
        .position(|r| r.2.as_ref() == "双壳")
        .unwrap();
    let id = entity(&src, i);
    let camera = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
        .look_at(Vec3::new(0.5, 1.5, 4.), Vec3::new(0.5, 1.5, 0.))?;
    let stop = AtomicBool::new(false);
    let scope = above(id, 0.)?;
    let (piece, stats) = src.physical_slice(&doc.world, &scope, &stop)?;
    assert_eq!(stats.removed_triangles, 4);
    assert!(Arc::ptr_eq(&src.libraries.0[0], &piece.libraries.0[0]));
    assert_eq!(
        triangles(&piece, i)?
            .iter()
            .map(|t| t.material)
            .collect::<Vec<_>>(),
        [None; 4]
    );
    let batch = FrozenScene::new(
        &doc,
        Path::new("./复合.glb"),
        Some(src),
        Illumination::UniformSky(0.),
    )?;
    let (mut trace, _) = batch
        .evaluate(doc.world.id(), true, Some(&scope), &stop)?
        .open(
            crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
            camera,
            [128, 128],
            &stop,
        )?;
    let pixels = photograph(&mut trace)?;
    let peaks = [0, 1].map(|channel| {
        pixels
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| p[channel])
            .fold(0., f32::max)
    });
    println!("追加库同实例去掉红槽、保留默认绿槽：{peaks:?}");
    assert!(peaks[0] < 0.001 && peaks[1] > 4.9);
    Ok(())
}
