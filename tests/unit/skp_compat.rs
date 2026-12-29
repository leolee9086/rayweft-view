//! convert.rs 对旧文件的兼容处理：最后一条记录之后的尾部字节，以及 TGA 贴图。
use super::*;
use skpwright::{Release, WriteOptions};

/// 测试的临时 SKP 放在 target 下，不用系统 TEMP。
fn scratch() -> Result<tempfile::TempDir> {
    Ok(tempfile::tempdir_in(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/target"
    ))?)
}

/// 10 英寸见方的正方形，在 SketchUp 的 XY 平面上（Z 向上）。
fn square() -> [[f64; 3]; 4] {
    [
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
    ]
}

/// 一个只有一组合格面的模型，写成一个可读的 SKP 文件。
fn box_model(path: &Path) -> Result<()> {
    let mut model = Model::new();
    let (group, _) = model.add_group(Entities::Root, "Box", Transform::IDENTITY)?;
    model.add_face(Entities::Definition(group), &square(), &[])?;
    model.write(path, &WriteOptions::new().release(Release::R2017))?;
    Ok(())
}

/// 模型里的面数（文件根加各定义）。
fn face_count(model: &Model) -> usize {
    let mut total = model.faces(Entities::Root).count();
    for d in model.definitions() {
        let Some(definition) = model.definition(d) else {
            continue;
        };
        total += model.faces(definition.entities()).count();
    }
    total
}

/// 2×2 的 TGA，由 image 的编码器写出（不是手搓的字节）。
fn tga() -> Result<Vec<u8>> {
    let image = image::RgbaImage::from_fn(2, 2, |x, y| {
        image::Rgba([(x * 100) as u8, (y * 100) as u8, 7, 255])
    });
    let mut out = Vec::new();
    use image::ImageEncoder;
    image::codecs::tga::TgaEncoder::new(&mut out).write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

#[test]
fn trailing_bytes_after_the_last_record_are_trimmed() -> Result<()> {
    let dir = scratch()?;
    let clean_dir = dir.path().join("clean");
    let padded_dir = dir.path().join("padded");
    std::fs::create_dir(&clean_dir)?;
    std::fs::create_dir(&padded_dir)?;
    let clean_path = clean_dir.join("legacy.skp");
    let padded_path = padded_dir.join("legacy.skp");
    box_model(&clean_path)?;
    let mut padded = std::fs::read(&clean_path)?;
    padded.extend([0u8; 8]);
    std::fs::write(&padded_path, &padded)?;

    // skpwright 的整文件语法会拒绝这份尾部多出字节的文件（退回字节扫描）。
    let refused = Model::parse(&padded)?;
    assert!(
        refused
            .diagnostics()
            .iter()
            .any(|d| matches!(d, Diagnostic::WholeFileRefused { .. })),
        "应带上 WholeFileRefused：{:?}",
        refused.diagnostics()
    );
    assert!(
        !refused
            .diagnostics()
            .iter()
            .any(|d| matches!(d, Diagnostic::WholeFile)),
        "原样解析不该走整文件语法：{:?}",
        refused.diagnostics()
    );

    // 读取器按诊断给出的记录边界重试，结果必须由整文件语法读完整份。
    let model = read_model(&padded_path)?;
    assert!(
        model
            .diagnostics()
            .iter()
            .any(|d| matches!(d, Diagnostic::WholeFile)),
        "重试应带 WholeFile：{:?}",
        model.diagnostics()
    );
    assert!(face_count(&model) > 0, "几何应读出来");
    assert_eq!(
        encode(&padded_path, &|_| {})?,
        encode(&clean_path, &|_| {})?,
        "尾部字节不应改变转换结果"
    );
    Ok(())
}

#[test]
fn a_truncated_stream_is_not_taken_as_a_record_boundary() -> Result<()> {
    let dir = scratch()?;
    let path = dir.path().join("cut.skp");
    box_model(&path)?;
    let mut bytes = std::fs::read(&path)?;
    bytes.pop();
    std::fs::write(&path, &bytes)?;
    // 截断不是“记录完整、末尾多字节”：不按尾部边界重试，也不该由整文件语法读完整份。
    let model = read_model(&path)?;
    assert!(
        !model
            .diagnostics()
            .iter()
            .any(|d| matches!(d, Diagnostic::WholeFile)),
        "截断的文件不该被当成整份读完：{:?}",
        model.diagnostics()
    );
    Ok(())
}

#[test]
fn tga_textures_become_png_and_noise_is_left_alone() -> Result<()> {
    let tga = tga()?;
    // 扩展名优先：.tga 用 image 解码后转成无损 PNG。
    let stored = embeddable(&tga, "Map__6_Falloff.tga")?;
    assert!(stored.starts_with(b"\x89PNG\r\n\x1a\n"), "应转成 PNG");
    let decoded = image::load_from_memory_with_format(&stored, image::ImageFormat::Png)?.to_rgba8();
    assert_eq!(decoded.dimensions(), (2, 2));
    assert_eq!(decoded.get_pixel(1, 1), &image::Rgba([100, 100, 7, 255]));
    // 没有扩展名时按 TGA 头校验。
    assert!(matches!(embeddable(&tga, "")?, Cow::Owned(_)));
    // 普通噪声不当成 TGA：没有 .tga 扩展名的原样保留，由宿主照常报“无解码器接受这份纹理”。
    let noise = b"not an image at all".as_slice();
    assert!(matches!(embeddable(noise, "")?, Cow::Borrowed(_)));
    assert!(matches!(
        embeddable(noise, "texture.bin")?,
        Cow::Borrowed(_)
    ));
    // 扩展名自称 TGA 但内容解不出来：如实报错，不悄悄吞掉。
    assert!(embeddable(noise, "texture.tga").is_err());
    // 宿主已认识的字节即使文件名叫 .tga 也原样传递。
    let png = b"\x89PNG\r\n\x1a\n".as_slice();
    assert!(matches!(embeddable(png, "x.tga")?, Cow::Borrowed(_)));
    Ok(())
}

#[test]
fn host_rejects_tga_and_accepts_the_png_replacement() -> Result<()> {
    let tga = tga()?;
    let catalog = crate::texture_plugins::Catalog::discover();
    let textures = catalog.snapshot()?;
    // 复现原故障：宿主内置解码器（PNG/JPEG/WebP/DDS）不接受 TGA。
    let refused = textures.resolve(None, &tga);
    assert!(refused.is_err(), "宿主没有 TGA 解码器：{refused:?}");
    let stored = embeddable(&tga, "Map__6_Falloff.tga")?;
    let texture = textures.resolve(None, &stored)?;
    assert_eq!(texture.dimensions(), (2, 2));
    Ok(())
}
