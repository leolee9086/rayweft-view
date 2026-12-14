//! 独立几何和通量标定，场景与测试模型无关。
use anyhow::{Result, ensure};
use std::process::Command;

#[test]
#[ignore = "需要硬件光追设备"]
fn thin_window_preserves_projection() -> Result<()> {
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let dir = tmp.path();
    let model = dir.join("pane.gltf");
    // 相机 z=2，透明面 z=0，白色发光条 z=-2、宽 2。90° 正方形画幅投影应为 64 像素。
    // 夹具使用与资产完全独立的白光、黑天空，不用房间材质名推断厚度。
    let scene = serde_json::json!({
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
    });
    std::fs::write(&model, serde_json::to_vec(&scene)?)?;
    let status=Command::new(env!("CARGO_BIN_EXE_rayweft-view")).arg("--render").arg(&model).arg(dir).arg("window")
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
    Ok(())
}
