//! 通过发行程序的实际 RT 路径验证非轴对称配光，不能以 CPU 解析测试替代。
use anyhow::{Context, Result, ensure};
use std::{path::PathBuf, process::Command};
#[test]
#[ignore = "需要硬件光追设备和 NVIDIA RTXDI-Assets ies-profiles"]
fn photometric_roll_on_hardware() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("RAYWEFT_IES_TEST_DIR").context("请指定配光目录")?)
        .canonicalize()?;
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let dir = tmp.path();
    // 16 米正方形标定板，零镜面白色漫反射；灯距 2 米，相机距 4 米。
    let plate = dir.join("plate.gltf");
    std::fs::write(
        &plate,
        r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":72,"uri":"data:application/octet-stream;base64,AAAAwQAAAMEAAAAAAAAAQQAAAMEAAAAAAAAAQQAAAEEAAAAAAAAAwQAAAMEAAAAAAAAAQQAAAEEAAAAAAAAAwQAAAEEAAAAA"}],"bufferViews":[{"buffer":0,"byteLength":72}],"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":6,"min":[-8,-8,0],"max":[8,8,0]}],"materials":[{"extensions":{"KHR_materials_pbrSpecularGlossiness":{"diffuseFactor":[1,1,1,1],"specularFactor":[0,0,0],"glossinessFactor":0}}}],"extensionsUsed":["KHR_materials_pbrSpecularGlossiness"],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}],"scene":0}"#,
    )?;
    let run = |name: &str, angle: f32| -> Result<image::Rgb32FImage> {
        let file = dir.join(format!("{name}.json"));
        let q = glam::Quat::from_rotation_z(angle).to_array();
        let rig = serde_json::json!({"graph":[{"type":"PhotometricLight","profile":"Umbrella.ies","rotation":q,"translation":[0,0,2],"intensity":0.002}]});
        std::fs::write(&file, serde_json::to_vec(&rig)?)?;
        let status=Command::new(env!("CARGO_BIN_EXE_rayweft-view")).arg("--light-rig").arg(file).arg(&root).arg("--render").arg(&plate).arg(dir).arg(name).args("--eye 0 0 4 --target 0 0 0 --vertical-fov 90 --width 384 --height 384 --frames 64 --sample-stats --signals --bounce-cap 2 --no-fast-bounce".split_whitespace()).status()?;
        ensure!(status.success(), "光追失败：{status}");
        let output = image::open(dir.join(name).join("sample-mean.exr"))?.into_rgb32f();
        ensure!(output.dimensions() == (384, 384), "错误画幅");
        Ok(output)
    };
    let a = run("normal", 0.)?;
    let b = run("turned", std::f32::consts::FRAC_PI_2)?;
    let (mut norm, mut delta) = (0., 0.);
    for (x, y, p) in a.enumerate_pixels() {
        let v = f64::from(p[0]);
        norm += v * v;
        delta += (v - f64::from(b[(y, 383 - x)][0])).powi(2);
    }
    let err = (delta / norm).sqrt();
    ensure!(err < 0.01, "光斑未随灯具转动：{err}");
    // 等距同入射角，余弦和距离衰减相消。独立核对原始 C0/C90 测点，防止旋转对称假通过。
    let mean = |x: u32, y: u32| {
        let mut sum = 0.;
        for i in x..x + 4 {
            for j in y..y + 4 {
                sum += a[(i, j)][0];
            }
        }
        sum / 16.
    };
    // 原始 Umbrella 轴向 5122 cd，调光 0.002。白板正入射 L = I / (πr²)。
    // 正交比和旋转都不能发现全局能量缩放错误；中心 4×4 像素允许有限足迹偏差。
    let reference = 5122. * 0.002 / (4. * std::f32::consts::PI);
    let center = mean(190, 190);
    let relative = (center / reference - 1.).abs();
    ensure!(relative < 0.01, "白板中心实测 {center}，参考 {reference}");
    println!("中心亮度 {center}，理论 {reference}，相对误差 {relative}");
    let ratio = mean(286, 190) / mean(190, 94);
    let expected = 3056. / 1017.;
    ensure!(
        (ratio / expected - 1.).abs() < 0.02,
        "正交配光比值：{ratio}"
    );
    println!("relative L2={err}, C0/C90={ratio}");
    Ok(())
}
