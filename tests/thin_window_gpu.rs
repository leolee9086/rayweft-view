//! 独立几何和通量标定，场景与测试模型无关。
use anyhow::{Result, ensure};
use std::process::Command;

fn pane_scene() -> serde_json::Value {
    // 相机 z=2，透明面 z=0，白色发光条 z=-2、宽 2。90° 正方形画幅投影应为 64 像素。
    // 夹具使用与资产完全独立的白光、黑天空，不用房间材质名推断厚度。
    serde_json::json!({
          "asset": {
            "version": "2.0"
          },
          "extensionsUsed": [
            "KHR_materials_transmission"
          ],
          "buffers": [
            {
              "byteLength": 144,
              "uri": "data:application/octet-stream;base64,AAAAwQAAAMEAAAAAAAAAQQAAAMEAAAAAAAAAQQAAAEEAAAAAAAAAwQAAAMEAAAAAAAAAQQAAAEEAAAAAAAAAwQAAAEEAAAAAAACAvwAAAMEAAADAAACAPwAAAMEAAADAAACAPwAAAEEAAADAAACAvwAAAMEAAADAAACAPwAAAEEAAADAAACAvwAAAEEAAADA"
            }
          ],
          "bufferViews": [
            {
              "buffer": 0,
              "byteOffset": 0,
              "byteLength": 72
            },
            {
              "buffer": 0,
              "byteOffset": 72,
              "byteLength": 72
            }
          ],
          "accessors": [
            {
              "bufferView": 0,
              "componentType": 5126,
              "count": 6,
              "type": "VEC3",
              "min": [
                -8,
                -8,
                0
              ],
              "max": [
                8,
                8,
                0
              ]
            },
            {
              "bufferView": 1,
              "componentType": 5126,
              "count": 6,
              "type": "VEC3",
              "min": [
                -1,
                -8,
                -2
              ],
              "max": [
                1,
                8,
                -2
              ]
            }
          ],
          "materials": [
            {
              "pbrMetallicRoughness": {
                "metallicFactor": 0,
                "roughnessFactor": 0
              },
              "extensions": {
                "KHR_materials_transmission": {
                  "transmissionFactor": 1
                }
              }
            },
            {
              "emissiveFactor": [
                1,
                1,
                1
              ],
              "pbrMetallicRoughness": {
                "baseColorFactor": [
                  0,
                  0,
                  0,
                  1
                ],
                "metallicFactor": 0
              }
            }
          ],
          "meshes": [
            {
              "primitives": [
                {
                  "attributes": {
                    "POSITION": 0
                  },
                  "material": 0
                }
              ]
            },
            {
              "primitives": [
                {
                  "attributes": {
                    "POSITION": 1
                  },
                  "material": 1
                }
              ]
            }
          ],
          "nodes": [
            {
              "mesh": 0
            },
            {
              "mesh": 1
            }
          ],
          "scenes": [
            {
              "nodes": [
                0,
                1
              ]
            }
          ],
          "scene": 0
    })
}

// 与原单层投影夹具共用几何，不更改任何外部资产。双面薄片之间能发生往返反射。
#[test]
#[ignore = "需要硬件光追设备"]
fn parallel_panes_energy() -> Result<()> {
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let dir = tmp.path();
    let mut failed = Vec::new();
    for count in [1u32, 2, 4] {
        let mut scene = pane_scene();
        scene["materials"][0]["doubleSided"] = true.into();
        for k in 1..count {
            scene["nodes"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"mesh":0,"translation":[0,0,-0.35*k as f32]}));
            scene["scenes"][0]["nodes"]
                .as_array_mut()
                .unwrap()
                .push((k + 1).into());
        }
        let name = format!("stack-{count}");
        let model = dir.join(format!("{name}.gltf"));
        std::fs::write(&model, serde_json::to_vec(&scene)?)?;
        let output=Command::new(env!("CARGO_BIN_EXE_rayweft-view")).env_remove("THREERT_APPROX")
            .arg("--render").arg(&model).arg(dir).arg(&name)
            .args("--eye 0 0 2 --target 0 0 0 --vertical-fov 10 --width 128 --height 128 --uniform-sky 0 --frames 512 --bounce-cap 8 --sample-interfaces --transmission-budget 16 --sample-stats --no-fast-bounce".split_whitespace()).output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let im = image::open(dir.join(&name).join("sample-mean.exr"))?.into_rgb32f();
        let mut measured = 0.;
        for y in 32..96 {
            for x in 32..96 {
                measured += f64::from(im[(x, y)][0]) / 4096.;
            }
        }
        // 正入射每片 R=1/13、T=12/13。对称无损系统串联时 R/T 相加。
        let expected = 12. / (12. + f64::from(count));
        println!("{name}: {measured:.7} vs {expected:.7}");
        if (measured - expected).abs() > 0.005 {
            failed.push((count, measured, expected));
        }
    }
    ensure!(failed.is_empty(), "多层透射超差：{failed:?}");
    Ok(())
}

#[test]
#[ignore = "需要硬件光追设备"]
fn thin_window_preserves_projection() -> Result<()> {
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let dir = tmp.path();
    let model = dir.join("pane.gltf");
    let scene = pane_scene();
    std::fs::write(&model, serde_json::to_vec(&scene)?)?;
    let status=Command::new(env!("CARGO_BIN_EXE_rayweft-view")).env_remove("THREERT_APPROX").arg("--render").arg(&model).arg(dir).arg("window")
        .args("--eye 0 0 2 --target 0 0 0 --vertical-fov 90 --width 256 --height 256 --uniform-sky 0 --frames 96 --bounce-cap 4 --sample-interfaces --transmission-budget 8 --sample-stats --no-fast-bounce".split_whitespace()).status()?;
    ensure!(status.success(), "标定渲染失败 {status}");
    let im = image::open(dir.join("window/sample-mean.exr"))?.into_rgb32f();
    let column = |x: u32| (112..144).map(|y| im[(x, y)][0]).sum::<f32>() / 32.;
    let width = (0..256).filter(|&x| column(x) > 0.5).count();
    let center = (120..136).map(column).sum::<f32>() / 16.;
    // 空气-玻璃-空气的非相干多次反射和：T = (1-F)/(1+F)，正入射 F=0.04。
    let expected = 0.96 / 1.04;
    println!("透射 {center}，参考 {expected}，投影宽度 {width}");
    ensure!(width.abs_diff(64) <= 1, "薄片产生虚假折射放大：{width}");
    ensure!(
        (center - expected).abs() < 0.015,
        "薄片正入射透射错误：{center}"
    );
    // 反向验证：相机放在窗与白板之间，只有入射光穿过玻璃。
    // 灯距 5 m，按入射余弦换算光强，使未遮挡的朗伯板中心亮度为 1。
    let mut receiver = scene;
    receiver["extensionsUsed"] = serde_json::json!([
        "KHR_materials_transmission",
        "KHR_materials_pbrSpecularGlossiness"
    ]);
    receiver["materials"][1] = serde_json::json!({"extensions":{"KHR_materials_pbrSpecularGlossiness":{"diffuseFactor":[1,1,1,1],"specularFactor":[0,0,0],"glossinessFactor":0}}});
    let incident = dir.join("incident.gltf");
    std::fs::write(&incident, serde_json::to_vec(&receiver)?)?;
    for (name, deg) in [("normal", 0f32), ("oblique", 55.)] {
        let a = deg.to_radians();
        let cos = a.cos();
        let lamp = serde_json::json!({"graph":[{"type":"PointLight","translation":[5.*a.sin(),0.,5.*cos-2.],"intensity":25.*std::f32::consts::PI/cos}]});
        let path = dir.join(format!("{name}.json"));
        std::fs::write(&path, serde_json::to_vec(&lamp)?)?;
        let status=Command::new(env!("CARGO_BIN_EXE_rayweft-view")).env_remove("THREERT_APPROX").arg("--light-rig").arg(&path).arg(dir).arg("--render").arg(&incident).arg(dir).arg(name)
            .args("--eye 0 0 -1 --target 0 0 -2 --vertical-fov 10 --width 128 --height 128 --frames 32 --sample-stats --bounce-cap 2 --sample-interfaces --transmission-budget 8 --no-fast-bounce".split_whitespace()).status()?;
        ensure!(status.success(), "窗后受光渲染失败 {status}");
        let film = image::open(dir.join(name).join("sample-mean.exr"))?.into_rgb32f();
        let y = (60..68)
            .flat_map(|i| (60..68).map(move |j| (i, j)))
            .map(|p| film[p][0])
            .sum::<f32>()
            / 64.;
        // 独立以 s、p 偏振分量计算空气到玻璃反射，再对平行双界面求和。
        let ct = (1. - (a.sin() / 1.5).powi(2)).sqrt();
        let rs = (cos - 1.5 * ct) / (cos + 1.5 * ct);
        let rp = (1.5 * cos - ct) / (1.5 * cos + ct);
        let f = (rs * rs + rp * rp) * 0.5;
        let t = (1. - f) / (1. + f);
        println!("窗后 {deg}°: 实测 {y}，理论 {t}");
        ensure!((y - t).abs() < 0.005, "窗后受光偏差 {deg}°: {y} vs {t}");
    }
    Ok(())
}
