//! 检验经标准存档和命令行交付的实际底片。两个框只选灯，不应裁掉接收墙。
use anyhow::{Result, ensure};
use bevy_ecs::prelude::World;
use glam::{Mat4, Vec3};
use rayweft_material_api::{Recipe, Settings};
use rayweft_view::{
    archive::{Contents, Export},
    camera::{ClipSet, Orbit},
    clipping::{ClipVolume, Filter},
    scene::{Geometry, Node, Primitive},
    transforms::{CameraEdit, Transforms, clips::Clip},
};
use std::{path::Path, process::Command};

fn fixture(path: &Path) -> Result<()> {
    let mut world = World::new();
    let mut plate = |material, name: &str, x, z, end, normal| -> Result<bevy_ecs::entity::Entity> {
        let mesh = Geometry(
            vec![Primitive {
                positions: vec![[x, -1., z], [end, -1., 0.], [end, 1., 0.], [x, 1., z]],
                indices: vec![0, 1, 2, 0, 2, 3],
                normals: vec![normal; 4],
                uv: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
                material: Some(material),
                image: None,
                color: [1.; 4],
            }]
            .into(),
        );
        let id = world
            .spawn((
                Node {
                    source_index: material,
                    parent: None,
                    local: Mat4::IDENTITY,
                    global: Mat4::IDENTITY,
                },
                mesh,
            ))
            .id();
        Transforms.rename(&mut world, id, name)?;
        Ok(id)
    };
    let lamp = plate(0, "灯板", -1., 1., -0.4, [0.857, 0., 0.514])?;
    plate(1, "接收墙", -0.4, 0., 1., [0., 0., 1.])?;
    let base = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.);
    let camera = base.look_at(Vec3::Z * base.distance(), Vec3::ZERO)?;
    Transforms.attach_camera(&mut world, camera);
    for min in [0., 2.] {
        let clip = Clip {
            enabled: true,
            shape: ClipVolume::new([None, Some(min), None], [None; 3])?,
            filter: Filter {
                include: Some([lamp].into()),
                ..Default::default()
            }
            .into(),
        };
        let (id, _) =
            Transforms.create_clip(&mut world, "灯板范围", Mat4::IDENTITY, clip, |_, _| {
                Ok(())
            })?;
        let scope = ClipSet::only(&world, vec![id])?;
        Transforms.edit_camera(&mut world, CameraEdit::Clips(scope))?;
        world
            .resource_mut::<rayweft_view::camera::Views>()
            .remember(camera, 1.)?;
    }
    let recipe = |base: f32, intensity| Recipe {
        settings: Settings {
            base: [base, base, base, 1.],
            rough: 0.8,
            double: true,
            emission: [1., 0., 0.],
            intensity,
            ..Default::default()
        },
        ..Default::default()
    };
    Export::capture(
        &mut world,
        Contents {
            enabled: true,
            items: vec![
                (0, "灯".into(), recipe(0.25, 12.)),
                (1, "墙".into(), recipe(0.45, 0.)),
            ],
        },
        true,
    )?
    .save(path)
}

#[test]
#[ignore = "需要硬件光追"]
fn physical_clips_saved_emission_and_film() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("黑天半灯.usdz");
    fixture(&path)?;
    let render = |name: &str, shot: &str, args: &[&str]| -> Result<f32> {
        let result = Command::new(env!("CARGO_BIN_EXE_rayweft-view"))
            .arg("--render")
            .arg(&path)
            .arg(dir.path())
            .arg(name)
            .args([
                "--shot",
                shot,
                "--width",
                "160",
                "--height",
                "160",
                "--uniform-sky",
                "0",
                "--frames",
                "32",
            ])
            .args(args)
            .output()?;
        ensure!(
            result.status.success(),
            "出图 {name}：{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let root = dir.path().join(name);
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("result.json"))?)?;
        let physical = args.contains(&"--physical-clips");
        assert_eq!(record["physical_clips"], physical);
        assert_eq!(record["result"]["plan"]["physical_clips"], physical);
        assert_eq!(record["camera_clip_count"], 1);
        if physical {
            let stats = &record["physical_slice"];
            assert_eq!(stats, &record["result"]["plan"]["physical_slice"]);
            if shot == "1" {
                assert_eq!(stats["fragments"], 3);
                assert!(record["result"]["paging"]["pilot_frames"].is_number());
            } else {
                assert_eq!(stats["removed_instances"], 1);
            }
        }
        let img = image::open(root.join("linear.exr"))?.to_rgb32f();
        let mean = (60..100)
            .flat_map(|y| (79..89).map(move |x| (x, y)))
            .map(|(x, y)| img.get_pixel(x, y).0[0])
            .sum::<f32>()
            / 400.;
        println!(
            "{name}：墙面线性红 {mean:.6}，剖切 {}，分页 {}",
            record["physical_slice"], record["result"]["paging"]
        );
        Ok(mean)
    };
    let visible_only = render("camera", "2", &[])?;
    let half = render(
        "half",
        "1",
        &["--physical-clips", "--tile", "80", "--reverse-tiles"],
    )?;
    let dark = render("dark", "2", &["--physical-clips"])?;
    assert!(visible_only > 1e-3 && (0.25..0.75).contains(&(half / visible_only)));
    assert!(dark.abs() < visible_only * 0.01);
    Ok(())
}
