//! 合成测试：不依赖任何真实素材，覆盖参数表、颜色/通道、UV、反转、透明度、玻璃、自发光、
//! 置换（不猜幅度）、缺失资源诊断与贴图共享。

use super::*;
use crate::{Archive, Asset, Settings};
use std::io::Write;

fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba(pixel(x, y)));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// 独立的临时包随测试结束释放；无需固定仓库位置或外部素材。
fn package(entries: &[(&str, Vec<u8>)]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("package.d5m");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for (name, bytes) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
    (dir, path)
}

fn params(items: &[(&str, f64, &str)]) -> String {
    let list: Vec<serde_json::Value> = items
        .iter()
        .map(|(name, kind, value)| {
            serde_json::json!({ "name": name, "type": kind, "value": value, "group": "", "default": false, "fromPlugin": 0 })
        })
        .collect();
    serde_json::to_string(&list).unwrap()
}

fn material_value(mat_info: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "m_test",
        "title": "测试材质",
        "uePath": "/Game/MatLib2/Base/Base/Base_9/m.m",
        "matInfo": mat_info,
    })
}

fn close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
}

#[test]
fn reads_colors_scalars_and_uv() {
    let (_dir, path) = package(&[("summary.txt", b"d5m".to_vec())]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        (
            "Diffuse (Color)",
            2.,
            "(R=0.500000,G=0.250000,B=0.125000,A=0.000000)",
        ),
        (
            "DiffuseColorStrength",
            1.,
            "X=1.200000 Y=0.000000 Z=0.000000",
        ),
        ("Opacity ", 1., "X=0.750000 Y=0.000000 Z=1.000000"),
        ("Metallic", 1., "X=0.250000 Y=0.000000 Z=1.000000"),
        (
            "Roughness Map (opacity)",
            1.,
            "X=0.400000 Y=0.000000 Z=1.000000",
        ),
        ("Specular", 1., "X=0.300000 Y=0.000000 Z=1.000000"),
        (
            "Normal Map (opacity)",
            1.,
            "X=0.500000 Y=0.000000 Z=1.000000",
        ),
        ("AoIntensity", 1., "X=0.170000 Y=0.000000 Z=1.000000"),
        ("Utiling", 1., "X=4.000000 Y=0.000000 Z=0.000000"),
        ("Vtiling", 1., "X=2.000000 Y=0.000000 Z=0.000000"),
        ("Xmove", 1., "X=0.100000 Y=0.000000 Z=1.000000"),
        ("Ymove", 1., "X=0.200000 Y=0.000000 Z=1.000000"),
        ("UVAngle", 1., "X=90.000000 Y=0.000000 Z=360.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    let s = &material.settings;
    assert_eq!(material.name, "测试材质");
    // Diffuse (Color) 的 alpha（0）只是占位：不透明度来自 Opacity。
    close(s.base[0], 0.6);
    close(s.base[1], 0.3);
    close(s.base[2], 0.15);
    close(s.base[3], 0.75);
    close(s.metal, 0.25);
    close(s.rough, 0.4);
    close(s.spec, 0.3);
    close(s.normal, 0.5);
    close(s.ao, 0.17);
    assert_eq!(s.repeat, [4., 2.]);
    assert_eq!(s.offset, [0.1, 0.2]);
    close(s.degrees, 90.);
    assert!(asset.warnings.is_empty(), "{:?}", asset.warnings);
}

#[test]
fn base_map_local_uv_wins_over_shared_uv() {
    let (_dir, path) = package(&[("summary.txt", b"d5m".to_vec())]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        ("Utiling", 1., "X=1.000000 Y=0.000000 Z=0.000000"),
        ("Vtiling", 1., "X=1.000000 Y=0.000000 Z=0.000000"),
        ("Local_UV_D", 1., "X=1.000000 Y=0.000000 Z=2.000000"),
        ("Utiling_D", 1., "X=5.000000 Y=0.000000 Z=10.000000"),
        ("Vtiling_D", 1., "X=6.000000 Y=0.000000 Z=10.000000"),
        ("Xmove_D", 1., "X=0.250000 Y=0.000000 Z=1.000000"),
        ("Ymove_D", 1., "X=0.500000 Y=0.000000 Z=1.000000"),
        ("UVAngle_D", 1., "X=45.000000 Y=0.000000 Z=360.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    assert_eq!(material.settings.repeat, [5., 6.]);
    assert_eq!(material.settings.offset, [0.25, 0.5]);
    close(material.settings.degrees, 45.);
}

#[test]
fn array_parameters_and_secondary_set_fill_gaps() {
    let (_dir, path) = package(&[(
        "textures/grass/albedo.png",
        png(2, 2, |_, _| [10, 20, 30, 255]),
    )]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let primary = serde_json::json!([
        { "name": "Diffuse Map", "type": 3, "value": "grass/albedo.png" },
        { "name": "CustomTexBlend", "type": 1, "value": "X=1.000000 Y=1.000000 Z=1.000000" }
    ]);
    let secondary = params(&[
        ("Normal Map One", 3., "grass/normal.png"),
        ("OpacityMap", 3., "grass/albedo.png"),
    ]);
    let value = serde_json::json!({
        "title": "草坪",
        "matInfo": primary,
        "matInfo2": secondary,
    });
    let material = from_json(&mut archive, &mut asset, "material.json", &value).unwrap();
    assert_eq!(material.maps[0], Some(0));
    // 次参数集的法线贴图补进来但包内没有 → 一条缺失诊断；matInfo2 本身也有一条说明。
    assert!(material.maps[1].is_none());
    assert!(asset.warnings.iter().any(|w| w.contains("matInfo2")));
    assert!(
        asset
            .warnings
            .iter()
            .any(|w| w.contains("法线贴图") && w.contains("不在包内")),
        "{:?}",
        asset.warnings
    );
    // 次参数集的 OpacityMap 与主参数集基础色是同一张图 → 不重复合成，只用它的 alpha。
    assert_eq!(asset.images.len(), 1);
    assert_eq!(material.settings.cutoff, -1.);
}

#[test]
fn roughness_inversion_and_gamma_mode() {
    let (_dir, path) = package(&[
        ("textures/um/r.png", png(1, 1, |_, _| [40, 40, 40, 255])),
        ("textures/um/d.png", png(1, 1, |_, _| [128, 128, 128, 255])),
    ]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        ("Diffuse Map", 3., "um/d.png"),
        (
            "DiffuseMap_GammaMode",
            1.,
            "X=0.000000 Y=0.000000 Z=0.000000",
        ),
        ("Roughness Map", 3., "um/r.png"),
        ("IsInverted_R", 1., "X=1.000000 Y=0.000000 Z=1.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    let roughness = material.maps[2].unwrap();
    let image = image::load_from_memory(&asset.images[roughness])
        .unwrap()
        .to_rgba8();
    assert_eq!(image.get_pixel(0, 0).0, [215, 215, 215, 255]);
    // 彩色图声明 GammaMode=0（线性字节），光纬按 sRGB 解码 → 先编码成 sRGB。
    let base = material.maps[0].unwrap();
    let image = image::load_from_memory(&asset.images[base])
        .unwrap()
        .to_rgba8();
    assert!(image.get_pixel(0, 0).0[0] > 150);
    assert!(asset.cache.contains_key("textures/um/r.png|inv"));
    assert!(asset.cache.contains_key("textures/um/d.png|srgb"));
}

#[test]
fn separate_opacity_map_is_composed_into_base_alpha() {
    let (_dir, path) = package(&[
        ("textures/um/d.png", png(2, 1, |_, _| [200, 100, 50, 255])),
        ("textures/um/o.png", png(2, 1, |_, _| [128, 128, 128, 255])),
    ]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        ("Diffuse Map", 3., "um/d.png"),
        ("OpacityMap", 3., "um/o.png"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    assert_eq!(material.settings.cutoff, -1.);
    let index = material.maps[0].unwrap();
    assert_eq!(asset.images.len(), 1);
    let image = image::load_from_memory(&asset.images[index])
        .unwrap()
        .to_rgba8();
    assert_eq!(image.get_pixel(0, 0).0, [200, 100, 50, 128]);
    assert_eq!(image.get_pixel(1, 0).0, [200, 100, 50, 128]);
}

#[test]
fn shared_diffuse_and_opacity_image_stays_single() {
    let (_dir, path) = package(&[("textures/um/d.png", png(1, 1, |_, _| [10, 20, 30, 77]))]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        ("Diffuse Map", 3., "um/d.png"),
        ("OpacityMap", 3., "um/d.png"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    assert_eq!(material.maps[0], Some(0));
    assert_eq!(material.settings.cutoff, -1.);
    assert_eq!(asset.images.len(), 1);
    // 同一张图：原样字节，alpha 已经是它自己的通道。
    let image = image::load_from_memory(&asset.images[0])
        .unwrap()
        .to_rgba8();
    assert_eq!(image.get_pixel(0, 0).0, [10, 20, 30, 77]);
}

#[test]
fn glass_maps_to_transmission_ior_and_thin() {
    let (_dir, path) = package(&[("summary.txt", b"d5m".to_vec())]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let glass = params(&[
        ("Refraction", 1., "X=1.200000 Y=1.000000 Z=3.000000"),
        ("ThinGlassEnable", 1., "X=1.000000 Y=0.000000 Z=0.000000"),
        ("GlassThickness", 1., "X=0.500000 Y=0.000000 Z=0.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&glass),
    )
    .unwrap();
    assert_eq!(material.settings.transmission, 1.);
    close(material.settings.ior, 1.2);
    assert!(material.settings.thin);
    // 只有玻璃厚度/薄玻璃开关为 0 的普通材质不算玻璃。
    let opaque = params(&[
        ("ThinGlassEnable", 1., "X=0.000000 Y=0.000000 Z=0.000000"),
        ("GlassThickness", 1., "X=0.500000 Y=0.000000 Z=0.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&opaque),
    )
    .unwrap();
    assert_eq!(material.settings.transmission, 0.);
    close(material.settings.ior, Settings::default().ior);
}

#[test]
fn emission_follows_switcher() {
    let (_dir, path) = package(&[("summary.txt", b"d5m".to_vec())]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let off = params(&[
        ("EmissiveSwitcher", 1., "X=0.000000 Y=0.000000 Z=0.000000"),
        (
            "Emissive Color",
            2.,
            "(R=1.000000,G=0.500000,B=0.250000,A=1.000000)",
        ),
        ("Light", 1., "X=4.000000 Y=0.000000 Z=0.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&off),
    )
    .unwrap();
    assert_eq!(material.settings.intensity, 0.);
    let on = params(&[
        ("EmissiveSwitcher", 1., "X=1.000000 Y=0.000000 Z=0.000000"),
        (
            "Emissive Color",
            2.,
            "(R=1.000000,G=0.500000,B=0.250000,A=1.000000)",
        ),
        ("light", 1., "X=4.000000 Y=0.000000 Z=0.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&on),
    )
    .unwrap();
    close(material.settings.intensity, 4.);
    assert_eq!(material.settings.emission, [1., 0.5, 0.25]);
}

#[test]
fn height_map_keeps_amplitude_unknown() {
    let (_dir, path) = package(&[("textures/um/h.png", png(1, 1, |_, _| [90, 90, 90, 255]))]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        ("Height Map", 3., "um/h.png"),
        ("Height Ratio", 1., "X=0.500000 Y=-2.000000 Z=2.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    assert_eq!(material.height_map, Some(0));
    // 不猜幅度：高度图保留、高度源指向它，置换幅度保持 0。
    assert_eq!(material.settings.height, 0.);
    assert!(material.settings.height_map);
    assert_eq!(material.maps, [None; 8]);
    assert!(
        asset.warnings.iter().any(|w| w.contains("Height Ratio")),
        "{:?}",
        asset.warnings
    );
}

#[test]
fn tiff_height_retains_gray16_in_transport_and_uses_one_slot() {
    use image::{ImageBuffer, ImageFormat, Luma};
    let mut bytes = std::io::Cursor::new(Vec::new());
    let samples = vec![0u16, 782, 32768, 65478, u16::MAX];
    let gray = ImageBuffer::<Luma<u16>, _>::from_raw(5, 1, samples.clone()).unwrap();
    gray.write_to(&mut bytes, ImageFormat::Tiff).unwrap();
    let (_dir, path) = package(&[("textures/h.tif", bytes.into_inner())]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let value = material_value(&params(&[("Height Map", 3., "h.tif")]));
    for _ in 0..2 {
        let m = from_json(&mut archive, &mut asset, "material.json", &value).unwrap();
        assert_eq!(m.height_map, Some(0));
        assert!(m.settings.height_map);
        assert_eq!(m.settings.height, 0.);
    }
    assert_eq!(asset.images.len(), 1);
    let png = &asset.images[0];
    assert_eq!(image::guess_format(png).unwrap(), ImageFormat::Png);
    assert_eq!(
        image::load_from_memory(png)
            .unwrap()
            .as_luma16()
            .unwrap()
            .as_raw(),
        &samples
    );
}

#[test]
fn non_native_images_are_transcoded_and_signatures_win_over_suffixes() {
    use image::ImageFormat;
    let rgb = image::RgbImage::from_pixel(2, 1, image::Rgb([20, 40, 80]));
    let mut bmp = std::io::Cursor::new(Vec::new());
    let mut tga = std::io::Cursor::new(Vec::new());
    rgb.write_to(&mut bmp, ImageFormat::Bmp).unwrap();
    rgb.write_to(&mut tga, ImageFormat::Tga).unwrap();
    let native = png(1, 1, |_, _| [1, 2, 3, 255]);
    let (_dir, path) = package(&[
        ("textures/a.bmp", bmp.into_inner()),
        ("textures/b.TGA", tga.into_inner()),
        ("textures/c.tga", native.clone()),
    ]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    for resource in ["a.bmp", "b.TGA", "c.tga"] {
        let id = texture(
            &mut archive,
            &mut asset,
            "",
            resource,
            "测试",
            Ops::default(),
        )
        .unwrap();
        let encoded = &asset.images[id];
        assert_eq!(image::guess_format(encoded).unwrap(), ImageFormat::Png);
        if resource == "c.tga" {
            assert_eq!(encoded, &native);
        } else {
            assert_eq!(image::load_from_memory(encoded).unwrap().into_rgb8(), rgb);
        }
    }
    assert!(asset.warnings.is_empty());
}

#[test]
fn overlarge_or_truncated_transcode_is_reported() {
    let mut bad = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(16385, 1)
        .write_to(&mut bad, image::ImageFormat::Bmp)
        .unwrap();
    let (_dir, path) = package(&[
        ("textures/bad.bmp", bad.into_inner()),
        ("textures/cut.tif", b"II*\x00".to_vec()),
    ]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    for path in ["bad.bmp", "cut.tif"] {
        assert!(texture(&mut archive, &mut asset, "", path, "测试", Ops::default()).is_none());
    }
    assert_eq!(asset.warnings.len(), 2);
    assert!(asset.images.is_empty());
}

#[test]
fn missing_and_broken_textures_are_reported() {
    let (_dir, path) = package(&[("textures/um/broken.png", b"not an image".to_vec())]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        ("Diffuse Map", 3., "um/missing.png"),
        ("Normal Map One", 3., "um/broken.png"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    assert_eq!(material.maps, [None; 8]);
    assert!(asset.images.is_empty());
    assert!(
        asset.warnings.iter().any(|w| w.contains("基础色贴图")
            && w.contains("um/missing.png")
            && w.contains("不在包内")),
        "{:?}",
        asset.warnings
    );
    assert!(
        asset
            .warnings
            .iter()
            .any(|w| w.contains("法线贴图") && w.contains("不是可识别的图片")),
        "{:?}",
        asset.warnings
    );
}

#[test]
fn identical_textures_are_shared_across_slots_and_materials() {
    let (_dir, path) = package(&[("textures/um/t.png", png(1, 1, |_, _| [200, 200, 200, 255]))]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[("AOMap", 3., "um/t.png"), ("SpecularMap", 3., "um/t.png")]);
    let first = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    assert_eq!(first.maps[5], Some(0));
    assert_eq!(first.maps[7], Some(0));
    assert_eq!(asset.images.len(), 1);
    // 另一个材质引用同一张图（大小写、分隔符不同也算同一张）→ 复用同一个下标。
    let other = params(&[("AOMap", 3., "UM\\T.PNG")]);
    let second = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&other),
    )
    .unwrap();
    assert_eq!(second.maps[5], Some(0));
    assert_eq!(asset.images.len(), 1);
}

#[test]
fn malformed_parameter_set_is_an_error_not_a_blank_material() {
    let (_dir, path) = package(&[("summary.txt", b"d5m".to_vec())]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let value = serde_json::json!({ "title": "坏参数", "matInfo": "{not json" });
    assert!(from_json(&mut archive, &mut asset, "", &value).is_err());
    // 不是对象更不行。
    assert!(from_json(&mut archive, &mut asset, "", &serde_json::json!(1)).is_err());
    // matInfo2 写坏只是忽略，不挡住主参数集。
    let value = serde_json::json!({ "title": "次参数坏", "matInfo": "[]", "matInfo2": "[oops" });
    let material = from_json(&mut archive, &mut asset, "", &value).unwrap();
    assert_eq!(material.name, "次参数坏");
    assert_eq!(material.settings, Settings::default());
    assert!(asset.warnings.iter().any(|w| w.contains("matInfo2")));
}

#[test]
fn bump_map_is_not_treated_as_a_tangent_space_normal_map() {
    let (_dir, path) = package(&[("textures/um/bump.png", png(1, 1, |_, _| [90, 90, 90, 255]))]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[("Bump Map", 3., "um/bump.png")]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    assert_eq!(material.maps[1], None);
    assert!(asset.images.is_empty());
}

#[test]
fn scalars_default_to_one_when_only_the_map_is_given() {
    let (_dir, path) = package(&[
        ("textures/um/m.png", png(1, 1, |_, _| [0, 0, 255, 255])),
        ("textures/um/r.png", png(1, 1, |_, _| [0, 128, 0, 255])),
        ("textures/um/s.png", png(1, 1, |_, _| [64, 64, 64, 255])),
    ]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        ("MetallicMap", 3., "um/m.png"),
        ("Roughness Map", 3., "um/r.png"),
        ("SpecularMap", 3., "um/s.png"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    // 有贴图没标量：标量取 1，让贴图自己决定。
    close(material.settings.metal, 1.);
    close(material.settings.rough, 1.);
    close(material.settings.spec, 1.);
    // 没有贴图也没有标量时才用光纬默认值。
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&params(&[])),
    )
    .unwrap();
    assert_eq!(material.settings.metal, 0.);
    close(material.settings.rough, 0.6);
    close(material.settings.spec, 0.5);
}

#[test]
fn slot_local_uv_and_unmapped_features_are_reported() {
    let (_dir, path) = package(&[("summary.txt", b"d5m".to_vec())]);
    let mut archive = Archive::open(&path).unwrap();
    let mut asset = Asset::default();
    let info = params(&[
        ("Utiling", 1., "X=1.000000 Y=0.000000 Z=0.000000"),
        ("Vtiling", 1., "X=1.000000 Y=0.000000 Z=0.000000"),
        ("Local_UV_N", 1., "X=1.000000 Y=0.000000 Z=2.000000"),
        ("Utiling_N", 1., "X=8.000000 Y=0.000000 Z=10.000000"),
        ("Vtiling_N", 1., "X=8.000000 Y=0.000000 Z=10.000000"),
        ("EnableCaustics", 1., "X=1.000000 Y=0.000000 Z=1.000000"),
        ("GlassThickness", 1., "X=0.500000 Y=0.000000 Z=0.000000"),
        ("Refraction", 1., "X=1.500000 Y=1.000000 Z=3.000000"),
        ("Wave Speed", 1., "X=0.200000 Y=0.000000 Z=1.000000"),
    ]);
    let material = from_json(
        &mut archive,
        &mut asset,
        "material.json",
        &material_value(&info),
    )
    .unwrap();
    assert_eq!(material.settings.repeat, [1., 1.]);
    assert!(
        asset
            .warnings
            .iter()
            .any(|w| w.contains("独立的 UV") && w.contains("法线")),
        "{:?}",
        asset.warnings
    );
    assert!(
        asset.warnings.iter().any(|w| {
            w.contains("没有对应字段")
                && w.contains("焦散")
                && w.contains("玻璃厚度")
                && w.contains("水面波动")
        }),
        "{:?}",
        asset.warnings
    );
}

#[test]
fn load_rejects_json_that_is_not_a_d5_material() {
    for (name, body) in [
        ("x.json", "{\"x\":1}"),
        ("material.json", "{\"x\":1}"),
        ("material.json", "{\"title\":\"空\",\"matInfo\":\"[]\"}"),
        ("material.json", "{\"title\":\"坏\",\"matInfo\":\"[oops\"}"),
        ("material.json", "[1,2,3]"),
        ("material.json", "not json"),
    ] {
        let (_dir, path) = package(&[
            (name, body.as_bytes().to_vec()),
            ("textures/um/d.png", png(1, 1, |_, _| [1, 2, 3, 255])),
        ]);
        assert!(load(&path).is_err(), "{name} {body} 不应该被当成材质");
    }
}
#[test]
fn load_reads_a_material_package() {
    let info = params(&[
        ("Diffuse Map", 3., "um/d.png"),
        ("Metallic", 1., "X=1.000000 Y=0.000000 Z=1.000000"),
    ]);
    let json = serde_json::json!({ "id": "m_1", "title": "独立材质", "matInfo": info });
    let (_dir, path) = package(&[
        ("material.json", serde_json::to_vec(&json).unwrap()),
        ("textures/um/d.png", png(1, 1, |_, _| [1, 2, 3, 255])),
    ]);
    let asset = load(&path).unwrap();
    assert_eq!(asset.materials.len(), 1);
    assert_eq!(asset.materials[0].name, "独立材质");
    assert_eq!(asset.materials[0].maps[0], Some(0));
    close(asset.materials[0].settings.metal, 1.);
    assert_eq!(asset.images.len(), 1);
    assert!(asset.nodes.is_empty() && asset.meshes.is_empty());
    assert!(asset.warnings.is_empty(), "{:?}", asset.warnings);
}

#[test]
fn ops_tag_and_locate_rules() {
    assert_eq!(Ops::default().tag(), "-");
    assert_eq!(pixel_ops(false, true, Some(true)).tag(), "inv+lin");
    assert_eq!(pixel_ops(true, false, Some(false)).tag(), "srgb");
    assert_eq!(pixel_ops(true, false, Some(true)).tag(), "-");
    assert_eq!(pixel_ops(false, false, None).tag(), "-");
    let (_dir, path) = package(&[
        ("textures/ModelTextures/a/1.jpg", b"x".to_vec()),
        ("sub/info.json", b"{}".to_vec()),
    ]);
    let archive = Archive::open(&path).unwrap();
    assert_eq!(
        locate(&archive, "info.json", "ModelTextures/a/1.jpg").as_deref(),
        Some("textures/ModelTextures/a/1.jpg")
    );
    assert_eq!(
        locate(
            &archive,
            "sub/info.json",
            "textures\\ModelTextures\\a\\1.jpg"
        )
        .as_deref(),
        Some("textures/ModelTextures/a/1.jpg")
    );
    assert_eq!(
        locate(&archive, "", "C:/Users/x/1.jpg").as_deref(),
        Some("textures/ModelTextures/a/1.jpg")
    );
    assert!(locate(&archive, "", "missing.png").is_none());
}
