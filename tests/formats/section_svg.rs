//! 生成一个方管和一块独立薄板，存成标准 USDZ 后由另一进程取截面。
use anyhow::{Context, Result, ensure};
use bevy_ecs::world::World;
use glam::{Mat4, Vec3};
use rayweft_view::{
    archive::{Contents, Export},
    camera::{ClipSet, Orbit, Views},
    clipping::{ClipVolume, Filter},
    scene::{Geometry, Node, Primitive},
    transforms::{CameraEdit, Transforms, clips::Clip},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[path = "section_save.rs"]
mod save;

const LABEL: &str = "方管 <A> & B";

fn quad(a: [f32; 2], b: [f32; 2]) -> Primitive {
    let ([x, y], [u, v]) = (a, b);
    Primitive {
        positions: vec![[x, y, -1.], [u, v, -1.], [u, v, 1.], [x, y, 1.]],
        indices: vec![0, 1, 2, 0, 2, 3],
        uv: vec![],
        image: None,
        color: [1.; 4],
        normals: vec![],
        material: Some(0),
    }
}

fn fixture(path: &Path) -> Result<()> {
    let mut w = World::new();
    let mut add = |parts: Vec<Primitive>, name: &str| -> Result<()> {
        let pose = Mat4::IDENTITY;
        let id = w
            .spawn((
                Node {
                    source_index: 0,
                    parent: None,
                    local: pose,
                    global: pose,
                },
                Geometry(parts.into()),
            ))
            .id();
        Transforms.rename(&mut w, id, name)
    };
    let mut tube = vec![];
    for r in [2., 1.] {
        let corners = [[-r, -r], [r, -r], [r, r], [-r, r]];
        for i in 0..4 {
            tube.push(quad(corners[i], corners[(i + 1) % 4]));
        }
    }
    add(tube, LABEL)?;
    add(vec![quad([-2., 3.], [2., 3.])], "薄板")?;
    let camera = Orbit::fit(-Vec3::splat(4.), Vec3::splat(4.), 1.);
    Transforms.attach_camera(&mut w, camera);
    for height in [0., 3.] {
        let config = Clip {
            enabled: true,
            filter: Filter::default().into(),
            shape: ClipVolume::new([None, None, Some(height)], [None; 3])?,
        };
        let (id, ()) =
            Transforms.create_clip(&mut w, "同名", Mat4::IDENTITY, config, |_, _| Ok(()))?;
        let set = ClipSet::only(&w, vec![id])?;
        Transforms.edit_camera(&mut w, CameraEdit::Clips(set))?;
        w.resource_mut::<Views>().remember(camera, 1.)?;
    }
    Export::capture(
        &mut w,
        Contents {
            enabled: true,
            items: vec![(0, "白色".into(), Default::default())],
        },
        true,
    )?
    .save(path)
}

fn result(output: Output) -> Result<Value> {
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let s = String::from_utf8(output.stdout)?;
    Ok(serde_json::from_str(
        s.lines().last().context("没有导出回执")?,
    )?)
}

fn export(input: &Path, dst: &Path, params: &[&str]) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_rayweft-view"))
        .arg("--export-section")
        .arg(input)
        .arg(dst)
        .args(params)
        .output()?)
}

// 直接读取路径，独立于程序返回的统计和剖切库，核对图面比例及开孔面积。
fn ring_area(path: &str) -> Result<f64> {
    let mut points = vec![];
    for pair in path.split(['M', 'L']).skip(1) {
        let mut nums = pair.split_whitespace();
        let x: f64 = nums.next().context("无横坐标")?.parse()?;
        let y: f64 = nums.next().context("无纵坐标")?.parse()?;
        ensure!(nums.next().is_none(), "多余坐标");
        points.push((x, y));
    }
    Ok(points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a.0 * b.1 - a.1 * b.0)
        .sum::<f64>()
        .abs()
        / 2.)
}

#[test]
fn saved_hole_open_plate_and_noclobber() -> Result<()> {
    let dir = super::dir();
    let input = dir.path().join("两种剖面.usdz");
    let dst = dir.path().join("图 1.svg");
    fixture(&input)?;
    let original = fs::read(&input)?;
    let inspect = || {
        result(
            Command::new(env!("CARGO_BIN_EXE_rayweft-view"))
                .arg("--inspect-model")
                .arg(&input)
                .output()?,
        )
    };
    let before = inspect()?;
    let catalog = &before["sections"];
    let slot = catalog["shots"][0][0].as_u64().unwrap() as usize;
    assert_eq!(catalog["boxes"][slot - 1]["faces"], json!(["z-min"]));
    assert_eq!(catalog["boxes"][slot - 1]["lower"][2], 0.);
    let options = ["--shot", "1", "--box", "1", "--face", "z-min"];
    let report = result(export(&input, &dst, &options)?)?;
    let data = &report["section"];
    assert_eq!(data["instances"], 2);
    assert_eq!(data["regions"], 1);
    assert_eq!(data["holes"], 1);
    assert_eq!(data["open_segments"], 2);
    assert!((data["area_m2"].as_f64().unwrap() - 12.).abs() < 1e-10);
    let svg = fs::read_to_string(&dst)?;
    let xml = roxmltree::Document::parse(&svg)?;
    assert_eq!(
        xml.root_element().tag_name().namespace(),
        Some("http://www.w3.org/2000/svg")
    );
    assert!(
        xml.descendants()
            .any(|n| n.has_tag_name("title") && n.text() == Some(LABEL))
    );
    let paths: Vec<_> = xml
        .descendants()
        .filter(|n| n.has_tag_name("path"))
        .collect();
    assert_eq!(paths.len(), 2);
    let filled = paths
        .iter()
        .find(|n| n.attribute("fill-rule") == Some("evenodd"))
        .unwrap();
    let d = filled.attribute("d").unwrap();
    assert_eq!(d.matches('Z').count(), 2);
    let areas = d
        .split_terminator('Z')
        .filter(|s| !s.trim().is_empty())
        .map(ring_area)
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(areas, vec![16., 4.]);
    let line = paths
        .iter()
        .find(|n| n.attribute("fill") == Some("none"))
        .unwrap();
    assert!(line.has_attribute("stroke-dasharray"));
    assert!(!line.attribute("d").unwrap().contains('Z'));
    assert!(!export(&input, &dst, &options)?.status.success());
    assert_eq!(fs::read_to_string(&dst)?, svg);
    for (shot, number, face) in [
        ("2", "1", "z-min"),
        ("1", "0", "z-min"),
        ("1", "1", "z-max"),
        ("0", "1", "z-min"),
    ] {
        let bad = dir.path().join("空图.svg");
        let r = export(
            &input,
            &bad,
            &["--box", number, "--face", face, "--shot", shot],
        )?;
        assert!(!r.status.success());
        assert!(!bad.try_exists()?);
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    assert_eq!(fs::read(&input)?, original);
    assert_eq!(inspect()?, before);
    Ok(())
}

#[test]
fn pat_from_disk_ink_coordinates_holes_and_failed_exports() -> Result<()> {
    let dir = super::dir();
    let input = dir.path().join("方管.usdz");
    let dst = dir.path().join("图案.svg");
    let pat = dir.path().join("图案 库.pat");
    fixture(&input)?;
    let source = fs::read(&input)?;
    let library = "\u{feff};%UNITS=MM\n*损坏\n0,0,0,0,0\n*横线, 单位毫米\n0,0,250,0,500\n*标点\n0,0,250,250,500,0,-500";
    fs::write(&pat, library)?;
    let path = pat.to_str().unwrap();
    let run = |dst: &Path, extra: &[&str]| {
        let mut args = vec!["--shot", "1", "--box", "1", "--face", "z-min"];
        args.extend_from_slice(extra);
        export(&input, dst, &args)
    };
    let args = ["--pat", path, "--pattern", "横线", "--at-m", "1.5,0"];
    let report = result(run(&dst, &args)?)?;
    assert_eq!(
        report["section"]["hatch"],
        json!({"name":"横线","unit_m":0.001,"at_m":[1.5,0.0],"regions":1,"strokes":12,"dots":0})
    );
    assert_eq!(report["section"]["open_segments"], 2);
    let svg = fs::read_to_string(&dst)?;
    let xml = roxmltree::Document::parse(&svg)?;
    let root = xml.root_element();
    let left: f64 = root.attribute("data-left-m").unwrap().parse()?;
    let top: f64 = root.attribute("data-top-m").unwrap().parse()?;
    let mask = xml
        .descendants()
        .find(|n| n.attribute("clip-rule") == Some("evenodd"))
        .unwrap();
    let wall = xml
        .descendants()
        .find(|n| n.attribute("fill-rule") == Some("evenodd"))
        .unwrap();
    assert_eq!(mask.attribute("d"), wall.attribute("d"));
    let mut ink = xml
        .descendants()
        .filter(|n| n.attribute("class") == Some("hatch"));
    let pen = ink.next().unwrap();
    assert!(ink.next().is_none());
    assert_eq!(pen.attribute("clip-path"), Some("url(#ink-1)"));
    let mut total = 0.;
    let d = pen.attribute("d").unwrap();
    assert_eq!(d.matches('M').count(), 12);
    for segment in d.split('M').skip(1) {
        let coords: Vec<f64> = segment
            .replace('L', " ")
            .split_whitespace()
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()?;
        let [x, y, u, v]: [f64; 4] = coords.try_into().unwrap();
        let (x, y, u) = (x + left, top - y, u + left);
        assert_eq!(y, top - v);
        assert!((-2.0..=2.0).contains(&x) && u <= 2. && u > x);
        assert!((y - 0.25).rem_euclid(0.5) == 0. && y.abs() < 2.);
        assert!(y.abs() > 1. || u <= -1. || x >= 1., "横线穿过孔洞");
        total += u - x;
    }
    assert_eq!(total, 24.);
    assert!(!run(&dst, &args)?.status.success());
    assert_eq!(fs::read_to_string(&dst)?, svg);
    let dots = dir.path().join("点.svg");
    let dot = result(run(&dots, &["--pat", path, "--pattern", "标点"])?)?;
    assert_eq!(dot["section"]["hatch"]["dots"], 48);
    assert_eq!(dot["section"]["hatch"]["strokes"], 0);
    let invalid = dir.path().join("空.svg");
    for args in [
        vec!["--pat", path],
        vec!["--pattern", "横线"],
        vec!["--pat", path, "--pattern", "损坏"],
        vec!["--pat", path, "--pattern", "横线", "--at-m", "0,0"],
        vec!["--pat", path, "--pattern", "横线", "--at-m", "1,0"],
        vec!["--pat", path, "--pattern", "横线", "--at-m", "NaN,0"],
        vec!["--pat", path, "--pattern", "横线", "--unit-m", "1e-15"],
    ] {
        assert!(!run(&invalid, &args)?.status.success(), "{args:?}");
        assert!(!invalid.try_exists()?);
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), 4);
    assert_eq!(fs::read(&input)?, source);
    assert_eq!(fs::read_to_string(&pat)?, library);
    Ok(())
}
