//! 跨进程走真实导入、建场、成片链路，避免拿保存器自报的参数代替渲染结果。
use anyhow::{Result, ensure};
use rayweft_view::{archive::Usd, environment::Lighting, import::ModelFormat};
use std::{fs, path::Path, process::Command};

const EXE: &str = env!("CARGO_BIN_EXE_rayweft-view");
const MODEL: &str = "examples/section-demo.usda";

#[test]
#[ignore = "需要硬件光追；无窗口，跨进程比较全部线性通道"]
fn detached_environment_renders_the_same_and_allows_explicit_override() -> Result<()> {
    let d = super::dir();
    let root = d.path();
    let source = root.join("窗户.exr");
    image::Rgb32FImage::from_fn(32, 16, |x, y| {
        image::Rgb([if x < 16 { 4. } else { 0.125 }, 0.25 + y as f32 / 32., 1.75])
    })
    .save(&source)?;
    let archive = root.join("场景.usdz");
    let saved = Command::new(EXE)
        .arg("--panorama")
        .arg(&source)
        .arg("--save-model")
        .arg(MODEL)
        .arg(&archive)
        .output()?;
    ensure!(
        saved.status.success(),
        "另存：{}",
        String::from_utf8_lossy(&saved.stderr)
    );
    let render = |model: &Path,
                  name: &str,
                  panorama: bool,
                  uniform: bool|
     -> Result<(Vec<f32>, serde_json::Value)> {
        let mut cmd = Command::new(EXE);
        cmd.env("THREERT_CACHE", "0").env("THREERT_SEED", "24301");
        if panorama {
            cmd.arg("--panorama").arg(&source);
        }
        cmd.arg("--render").arg(model).arg(root).arg(name).args([
            "--width",
            "160",
            "--height",
            "96",
            "--frames",
            "4",
            "--physical-clips",
        ]);
        if uniform {
            cmd.args(["--uniform-sky", "0"]);
        }
        let out = cmd.output()?;
        ensure!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let result = root.join(name);
        let report = serde_json::from_slice(&fs::read(result.join("result.json"))?)?;
        let linear = image::open(result.join("linear.exr"))?
            .into_rgb32f()
            .into_raw();
        assert_eq!(linear.len(), 160 * 96 * 3);
        assert!(linear.iter().all(|x| x.is_finite()));
        Ok((linear, report))
    };
    // 以同一份几何作基准，排除另存模型时点序和求交顺序的差别。
    let (reference, external) = render(&archive, "explicit", true, false)?;
    assert_eq!(external["environment"]["map"]["name"], "窗户.exr");
    assert_eq!(external["light_rig"]["sky"], "panorama");
    fs::remove_file(&source)?;
    let moved = root.join("moved");
    fs::create_dir(&moved)?;
    let path = moved.join("新名字.usdz");
    fs::rename(&archive, &path)?;
    let (actual, report) = render(&path, "restored", false, false)?;
    assert_eq!(report["environment"]["map"]["name"], "窗户.exr");
    assert_eq!(report["physical_clips"], true);
    let max_error = reference
        .iter()
        .zip(&actual)
        .map(|(a, b)| (a - b).abs())
        .fold(0_f32, f32::max);
    println!(
        "{} 个线性通道，直接载入与脱源重开最大绝对误差 {max_error}",
        actual.len()
    );
    assert_eq!(max_error, 0.);
    let (black, overridden) = render(&path, "black", false, true)?;
    assert!(overridden["environment"].is_null());
    assert!(actual.iter().zip(&black).any(|(a, b)| a - b > 1.));
    let mut doc = Usd.open(&path)?;
    let adjusted = moved.join("edited.usdz");
    let mut sky = doc.world.resource_mut::<Lighting>();
    sky.ev = -1.;
    sky.background_ev = -1.;
    sky.yaw = 180.;
    sky.key = 3.5;
    sky.azimuth = 18.;
    sky.elevation = 70.;
    sky.diameter = 0.8;
    sky.linked = false;
    doc.export_snapshot(None)?.save(&adjusted)?;
    let (edited, report) = render(&adjusted, "edited", false, false)?;
    assert_eq!(report["environment"]["key"], 3.5);
    assert_eq!(report["environment"]["linked"], false);
    // 蓝色各方向相同，背景应分别乘上天球曝光和相机背景补偿。
    println!(
        "首像素蓝：原始 {}，编辑后 {}，显式纯黑 {}",
        actual[2], edited[2], black[2]
    );
    assert!((actual[2] - 1.75).abs() < 0.01);
    assert!((edited[2] - 1.75 / 4.).abs() < 0.01);
    assert!(black[2].abs() < 0.01);
    Ok(())
}

#[test]
#[ignore = "需要硬件光追；原始样本、实际显影及同画幅两种分块顺序"]
fn photography_exposure_preserves_path_means_and_locks_the_whole_sensor() -> Result<()> {
    use serde_json::{Value, json};
    let dir = super::dir();
    let root = dir.path();
    let render = |name: &str, exposure: Value, extra: &[&str]| -> Result<Value> {
        let out = Command::new(EXE)
            .env("THREERT_CACHE", "0")
            .env("THREERT_SEED", "24301")
            .args(["--render", MODEL])
            .arg(root)
            .arg(name)
            .args([
                "--width",
                "768",
                "--height",
                "432",
                "--frames",
                "2",
                "--uniform-sky",
                "1",
                "--exposure",
            ])
            .arg(exposure.to_string())
            .args(extra)
            .output()?;
        ensure!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&fs::read(
            root.join(name).join("result.json"),
        )?)?)
    };
    let physical = |seconds: f32| json!({"mode":"physical","aperture":2.,"iso":400.,"shutter_seconds":seconds});
    let auto = |ev: f32| json!({"mode":"auto", "compensation": ev});
    let read = |name: &str, file: &str| -> Result<Vec<f32>> {
        Ok(image::open(root.join(name).join(file))?
            .into_rgb32f()
            .into_raw())
    };
    let scale = |v: &Value| {
        v["result"]["exposure_scale"]
            .as_f64()
            .expect("缺少曝光倍率")
    };
    render("raw1", physical(0.25), &["--sample-stats"])?;
    render("raw2", physical(0.5), &["--sample-stats"])?;
    let a = read("raw1", "sample-mean.exr")?;
    let b = read("raw2", "sample-mean.exr")?;
    assert!(a.iter().any(|x| *x > 0.) && a.iter().all(|x| x.is_finite()));
    let max = a
        .iter()
        .zip(&b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0_f32, f32::max);
    println!("{} 个原始线性通道，快门加倍最大绝对误差 {max}", a.len());
    assert_eq!(max, 0.);
    let fast = render("fast", physical(0.25), &[])?;
    let slow = render("slow", physical(0.5), &[])?;
    assert_eq!((scale(&fast), scale(&slow)), (0.25, 0.5));
    let linear = |name| read(name, "linear.exr");
    let sky = (linear("fast")?[0], linear("slow")?[0]);
    assert!(sky.0 > 0. && (sky.0 - sky.1).abs() < 1e-5);
    assert!((sky.1 as f64 * scale(&slow) / (sky.0 as f64 * scale(&fast)) - 2.).abs() < 1e-4);
    let png = |name: &str| -> Result<_> {
        Ok(image::open(root.join(name).join("display.png"))?.into_rgb8())
    };
    assert!(png("slow")?[(0, 0)][0] > png("fast")?[(0, 0)][0]);
    let neutral = render("neutral", auto(0.), &[])?;
    let plus = render("plus", auto(1.), &[])?;
    let paged = render("paged", auto(1.), &["--tile", "384", "--verify-order"])?;
    println!(
        "快门倍率 {} → {}，自动补偿 {} → {}，分页 {}",
        scale(&fast),
        scale(&slow),
        scale(&neutral),
        scale(&plus),
        scale(&paged)
    );
    assert!((scale(&plus) / scale(&neutral) - 2.).abs() < 1e-4);
    assert_eq!(paged["result"]["automatic"], true);
    assert_eq!(paged["result"]["plan"]["camera_exposure"]["mode"], "auto");
    assert_eq!(scale(&plus), scale(&paged));
    assert_eq!(scale(&paged), scale(&paged["comparison"]["repeat"]));
    assert_eq!(
        png("paged")?
            .as_raw()
            .iter()
            .zip(
                image::open(root.join("paged/opposite.png"))?
                    .into_rgb8()
                    .as_raw()
            )
            .filter(|(a, b)| a != b)
            .count(),
        0
    );
    Ok(())
}

/// 色温必须真的进入成片：太阳和环境各自独立，6500 K 白点与旧版原色逐像素相同。
#[test]
#[ignore = "需要硬件光追；无窗口跨进程比较全部线性通道"]
fn kelvin_temperature_changes_the_render_and_the_white_point_matches_the_original() -> Result<()> {
    let d = super::dir();
    let root = d.path();
    let source = root.join("中性.exr");
    image::Rgb32FImage::from_fn(32, 16, |_, _| image::Rgb([1., 1., 1.])).save(&source)?;
    let archive = root.join("色温.usdz");
    let saved = Command::new(EXE)
        .arg("--panorama")
        .arg(&source)
        .arg("--save-model")
        .arg(MODEL)
        .arg(&archive)
        .output()?;
    ensure!(
        saved.status.success(),
        "另存：{}",
        String::from_utf8_lossy(&saved.stderr)
    );
    let render = |model: &Path, name: &str| -> Result<(Vec<f32>, serde_json::Value)> {
        let out = Command::new(EXE)
            .env("THREERT_CACHE", "0")
            .env("THREERT_SEED", "24301")
            .arg("--render")
            .arg(model)
            .arg(root)
            .arg(name)
            .args(["--width", "160", "--height", "96", "--frames", "4"])
            .output()?;
        ensure!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let result = root.join(name);
        let report = serde_json::from_slice(&fs::read(result.join("result.json"))?)?;
        let linear = image::open(result.join("linear.exr"))?
            .into_rgb32f()
            .into_raw();
        assert_eq!(linear.len(), 160 * 96 * 3);
        Ok((linear, report))
    };
    let edit = |name: &str, sun: Option<f32>, environment: Option<f32>| {
        let mut doc = Usd.open(&archive)?;
        {
            let mut sky = doc.world.resource_mut::<Lighting>();
            // 导入 HDR 时主光默认关闭。四组保持同样的非零功率，只改变色温。
            sky.key = 1.;
            sky.sun_kelvin = sun;
            sky.environment_kelvin = environment;
        }
        let path = root.join(format!("{name}.usdz"));
        doc.export_snapshot(None)?.save(&path)?;
        render(&path, name)
    };
    let max_error = |a: &[f32], b: &[f32]| {
        a.iter()
            .zip(b)
            .map(|(x, y)| (x - y).abs())
            .fold(0_f32, f32::max)
    };
    let mean =
        |p: &[f32], c: usize| p.iter().skip(c).step_by(3).sum::<f32>() / (p.len() / 3) as f32;
    let (base, report) = edit("base", None, None)?;
    assert_eq!(report["environment"]["key"], 1.0);
    assert!(report["environment"]["sun_kelvin"].is_null());
    assert!(report["environment"]["environment_kelvin"].is_null());
    // 6500 K 是白点：与旧版原色逐像素相同。
    let (white, report) = edit("white", Some(6500.), Some(6500.))?;
    assert_eq!(report["environment"]["sun_kelvin"], 6500.0);
    assert_eq!(report["environment"]["environment_kelvin"], 6500.0);
    assert_eq!(max_error(&base, &white), 0., "6500 K 必须与旧版原色相同");
    // 太阳与环境各自独立地改变成片。
    let (sun, report) = edit("sun", Some(3000.), None)?;
    assert_eq!(report["environment"]["sun_kelvin"], 3000.0);
    assert!(report["environment"]["environment_kelvin"].is_null());
    let (sky, report) = edit("sky", None, Some(3000.))?;
    assert!(report["environment"]["sun_kelvin"].is_null());
    assert_eq!(report["environment"]["environment_kelvin"], 3000.0);
    assert!(max_error(&base, &sun) > 0.01, "太阳色温没有进入成片");
    assert!(max_error(&base, &sky) > 0.01, "环境色温没有进入成片");
    assert!(max_error(&sun, &sky) > 0.01, "太阳与环境色温应各自独立");
    // 3000 K 更暖：整体红色升、蓝色降。
    println!(
        "平均 RGB：原色 ({:.3}, {:.3}, {:.3})，3000 K 天球 ({:.3}, {:.3}, {:.3})",
        mean(&base, 0),
        mean(&base, 1),
        mean(&base, 2),
        mean(&sky, 0),
        mean(&sky, 1),
        mean(&sky, 2)
    );
    assert!(
        mean(&sky, 0) > mean(&base, 0) && mean(&sky, 2) < mean(&base, 2),
        "3000 K 天球应更暖"
    );
    Ok(())
}
