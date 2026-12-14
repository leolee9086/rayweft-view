//! 独立面积积分验收天空穿窗；不依赖渲染器的采样密度、BSDF 或场景资源。
use anyhow::{Result, ensure};
use serde_json::json;
use std::{path::Path, process::Command};

fn fixture(dir: &Path, glass: bool) -> Result<()> {
    use glam::Vec3;
    let (x, y, z) = (Vec3::X, Vec3::Y, Vec3::Z);
    let mut data = Vec::new();
    let mut views = vec![];
    let mut accessors = vec![];
    let mut meshes = vec![];
    let mut quad = |o: Vec3, u: Vec3, v: Vec3, m: u32| {
        let i = meshes.len();
        let extent = u.abs() + v.abs();
        views.push(json!({"buffer":0,"byteOffset":data.len(),"byteLength":72}));
        for p in [
            o - u - v,
            o + u - v,
            o + u + v,
            o - u - v,
            o + u + v,
            o - u + v,
        ] {
            for a in p.to_array() {
                data.extend(a.to_le_bytes());
            }
        }
        accessors.push(json!({"bufferView":i,"componentType":5126,"count":6,"type":"VEC3","min":(o-extent).to_array(),"max":(o+extent).to_array()}));
        meshes.push(json!({"primitives":[{"attributes":{"POSITION":i},"material":m}]}));
    };
    // 黑墙隔绝窗外其余方向，微小白色接收板将玻璃内反射的二次照明压到容差以下。
    quad(-2. * z, 0.08 * x, 0.08 * y, 1);
    for s in [-1., 1.] {
        quad(s * 2. * x - z, 2. * y, z, 0);
        quad(s * 2. * y - z, 2. * x, z, 0);
        quad(s * 1.5 * x, 0.5 * x, 2. * y, 0);
        quad(s * 1.5 * y, x, 0.5 * y, 0);
    }
    quad(-2.01 * z, 2. * x, 2. * y, 0);
    if glass {
        quad(Vec3::ZERO, x, y, 2);
    }
    let diffuse = |r: f32| json!({"doubleSided":true,"extensions":{"KHR_materials_pbrSpecularGlossiness":{"diffuseFactor":[r,r,r,1],"specularFactor":[0,0,0],"glossinessFactor":0}}});
    let pane = json!({"doubleSided":true,"pbrMetallicRoughness":{"metallicFactor":0,"roughnessFactor":0},"extensions":{"KHR_materials_transmission":{"transmissionFactor":1}}});
    let nodes: Vec<_> = (0..meshes.len()).map(|i| json!({"mesh":i})).collect();
    let ids: Vec<_> = (0..meshes.len()).collect();
    let doc = json!({"asset":{"version":"2.0"},"extensionsUsed":["KHR_materials_transmission","KHR_materials_pbrSpecularGlossiness"],"buffers":[{"uri":"box.bin","byteLength":data.len()}],"bufferViews":views,"accessors":accessors,"materials":[diffuse(0.),diffuse(1.),pane],"meshes":meshes,"nodes":nodes,"scenes":[{"nodes":ids}],"scene":0});
    std::fs::write(dir.join("box.bin"), data)?;
    std::fs::write(dir.join("box.gltf"), serde_json::to_vec(&doc)?)?;
    Ok(())
}

// 平行窗与白板间距 2，单位天空：dL = T cos²θ dA / (π r²)。
fn reference(px: u32, py: u32, glass: bool) -> f64 {
    let pos = |p: u32| ((p as f64 + 0.5) / 48. - 1.) * 2.5f64.to_radians().tan();
    let (x, y) = (pos(px), pos(py));
    let mut sum = 0.;
    const N: u32 = 64;
    let step = 2. / N as f64;
    for i in 0..N {
        for j in 0..N {
            let dx = (i as f64 + 0.5) * step - 1. - x;
            let dy = (j as f64 + 0.5) * step - 1. - y;
            let r2 = 4. + dx * dx + dy * dy;
            let c = 2. / r2.sqrt();
            let t = if glass {
                let ct = (1. - (1. - c * c) / 2.25).sqrt();
                let f = 0.5
                    * (((c - 1.5 * ct) / (c + 1.5 * ct)).powi(2)
                        + ((1.5 * c - ct) / (1.5 * c + ct)).powi(2));
                (1. - f) / (1. + f)
            } else {
                1.
            };
            sum += t * c * c / r2;
        }
    }
    sum * step * step / std::f64::consts::PI
}

#[test]
#[ignore = "需要硬件光追设备"]
fn sky_window_integral() -> Result<()> {
    for glass in [false, true] {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let dir = tmp.path();
        fixture(dir, glass)?;
        let reference: Vec<_> = (0..96)
            .flat_map(|y| (0..96).map(move |x| reference(x, y, glass)))
            .collect();
        let mut baseline = 0.;
        for name in ["ordinary", "portal"] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_rayweft-view"));
            cmd.env_remove("THREERT_APPROX").arg("--render").arg(dir.join("box.gltf")).arg(dir).arg(name)
                .args("--eye 0 0 -1 --target 0 0 -2 --vertical-fov 5 --width 96 --height 96 --uniform-sky 1 --frames 512 --bounce-cap 4 --sample-interfaces --transmission-budget 8 --sample-stats --no-fast-bounce".split_whitespace());
            if name == "portal" {
                cmd.args("--aperture 0 0 0 1 0 0 0 1 0 0.8".split_whitespace());
            }
            ensure!(cmd.status()?.success(), "采光渲染失败");
            let im = image::open(dir.join(name).join("sample-mean.exr"))?.into_rgb32f();
            ensure!(im.dimensions() == (96, 96));
            let mut err = 0.;
            let mut sq = 0.;
            let mut total = 0.;
            for (p, &target) in im.pixels().zip(&reference) {
                let d = (0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]) as f64 - target;
                err += d;
                sq += d * d;
                total += target;
            }
            let bias = err / total;
            let rmse = (sq / reference.len() as f64).sqrt();
            println!("玻璃={glass} {name} 均值相对偏差={bias:.6} RMSE={rmse:.6}");
            ensure!(bias.abs() < 0.01 && rmse.is_finite(), "采光能量偏差 {bias}");
            if name == "ordinary" {
                baseline = rmse;
            } else {
                ensure!(rmse < baseline, "窗孔采样未降低误差：{rmse} vs {baseline}");
            }
        }
    }
    Ok(())
}
