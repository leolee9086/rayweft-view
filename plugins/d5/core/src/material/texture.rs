//! 贴图读取：包内相对路径解析、按像素变换去重、解码/变换/重编码。D5A、D5M 与旧版 XML 共用。
//!
//! `Asset::images` 存放可直接交给光纬的编码字节。原生可读且无需变换的图原样保留；
//! 其余支持的图片转 PNG。反转、sRGB/线性转换和 alpha 合成按材质槽的 RGBA8 约定处理。
//! 去重键 = `包内条目名|像素变换`，所以同一张图的原样版本与反转版本各存一份，互不覆盖。

use crate::{Archive, Asset};
use anyhow::Result;
use image::{ImageFormat, RgbaImage};

/// 数据图与彩色图在光纬里的采样约定不同，只有 D5 的 `*_GammaMode` 与它不一致时才转换像素。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gamma {
    /// 原样保存（D5 的默认：彩色图 sRGB、数据图线性，与光纬一致）。
    #[default]
    Keep,
    /// 按 sRGB 编码存的字节 → 线性（光纬按线性读取数据图）。
    ToLinear,
    /// 线性字节 → sRGB 编码（光纬按 sRGB 解码彩色图）。
    ToSrgb,
}

/// 像素变换。与包内条目名一起构成去重键，所以同一张图的不同处理各存一份。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ops {
    /// 反转 RGB（D5 的 `IsInverted_*`）。
    pub invert: bool,
    pub gamma: Gamma,
}

impl Ops {
    /// 去重键里的变换标签：`-`，或 `inv`、`lin`、`srgb` 用 `+` 连接。
    pub fn tag(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.invert {
            parts.push("inv");
        }
        match self.gamma {
            Gamma::Keep => {}
            Gamma::ToLinear => parts.push("lin"),
            Gamma::ToSrgb => parts.push("srgb"),
        }
        if parts.is_empty() {
            "-".to_owned()
        } else {
            parts.join("+")
        }
    }

    fn identity(&self) -> bool {
        !self.invert && self.gamma == Gamma::Keep
    }
}

/// 把 D5 的 `*_GammaMode`（1 = 贴图按 sRGB 编码存储）和光纬的采样约定对齐。
///
/// `color` = 该槽在光纬按 sRGB 采样（0 基础色、4 自发光），其余槽按线性读取；
/// `srgb` 为 `None` 时按 D5 的缺省（彩色图 sRGB、数据图线性），与光纬一致，不转换。
pub fn pixel_ops(color: bool, invert: bool, srgb: Option<bool>) -> Ops {
    let gamma = match (color, srgb) {
        (true, Some(false)) => Gamma::ToSrgb,
        (false, Some(true)) => Gamma::ToLinear,
        _ => Gamma::Keep,
    };
    Ops { invert, gamma }
}

/// 解析 `resource` 指向的包内条目。D5 的贴图路径相对 JSON 同级的 `textures/` 目录；
/// 旧版 XML 里的本机绝对路径只按文件名在包内找唯一同名资源，绝不落到磁盘。
pub fn locate(archive: &Archive, base: &str, resource: &str) -> Option<String> {
    let resource = resource.trim().replace('\\', "/");
    let resource = resource.trim_start_matches("./");
    if resource.is_empty() {
        return None;
    }
    if resource.starts_with('/') || resource.contains(':') {
        let name = resource.rsplit('/').next()?;
        return archive.resolve("", name);
    }
    if resource.to_ascii_lowercase().starts_with("textures/") {
        return archive.resolve(base, resource);
    }
    archive
        .resolve(base, &format!("textures/{resource}"))
        .or_else(|| archive.resolve(base, resource))
}

/// 读取、按需变换并去重一张贴图，返回它在 `asset.images` 里的下标。缺失或损坏只记一条诊断。
pub fn texture(
    archive: &mut Archive,
    asset: &mut Asset,
    base: &str,
    resource: &str,
    what: &str,
    ops: Ops,
) -> Option<usize> {
    let Some(entry) = locate(archive, base, resource) else {
        asset.warnings.push(format!("{what}「{resource}」不在包内"));
        return None;
    };
    let key = format!("{entry}|{}", ops.tag());
    if let Some(&index) = asset.cache.get(&key) {
        return Some(index);
    }
    let bytes = match archive.read(&entry) {
        Ok(bytes) => bytes,
        Err(error) => {
            asset
                .warnings
                .push(format!("{what}「{resource}」读取失败：{error}"));
            return None;
        }
    };
    let format = match source_format(&entry, &bytes) {
        Ok(format) => format,
        Err(error) => {
            asset
                .warnings
                .push(format!("{what}「{resource}」不是可识别的图片：{error}"));
            return None;
        }
    };
    if !format.reading_enabled() {
        asset.warnings.push(format!(
            "{what}「{resource}」是 {format:?}，当前构建不能解码这种图片"
        ));
        return None;
    }
    // 宿主按签名接收 PNG/JPEG/WebP。插件能打开的其它格式不能原样交给宿主。
    let stored = if ops.identity()
        && matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
        ) {
        bytes
    } else {
        match transform(&bytes, format, ops) {
            Ok(png) => png,
            Err(error) => {
                asset
                    .warnings
                    .push(format!("{what}「{resource}」无法解码：{error}"));
                return None;
            }
        }
    };
    let index = asset.images.len();
    asset.images.push(stored);
    asset.cache.insert(key, index);
    Some(index)
}

/// 把不透明度贴图的亮度写进基础色贴图的 alpha 通道（D5 的 `OpacityMap` 是独立灰度图）。
///
/// `rgb` 为 `None` 时底色取白；两张图尺寸不同时按最近邻把底色缩到不透明度图的尺寸。
#[allow(clippy::too_many_arguments)]
pub fn composite(
    archive: &mut Archive,
    asset: &mut Asset,
    base: &str,
    rgb: Option<&str>,
    alpha: &str,
    what: &str,
    rgb_ops: Ops,
    alpha_ops: Ops,
) -> Option<usize> {
    let Some(alpha_entry) = locate(archive, base, alpha) else {
        asset.warnings.push(format!("{what}「{alpha}」不在包内"));
        return None;
    };
    let rgb_entry = rgb.and_then(|resource| {
        let entry = locate(archive, base, resource);
        if entry.is_none() {
            asset.warnings.push(format!("{what}「{resource}」不在包内"));
        }
        entry
    });
    let key = format!(
        "{}+{}|{}+{}",
        rgb_entry.as_deref().unwrap_or("-"),
        alpha_entry,
        rgb_ops.tag(),
        alpha_ops.tag()
    );
    if let Some(&index) = asset.cache.get(&key) {
        return Some(index);
    }
    let mut alpha_image = decode(archive, asset, &alpha_entry, alpha, what)?;
    apply(&mut alpha_image, alpha_ops);
    let (width, height) = alpha_image.dimensions();
    let mut rgb_image = match &rgb_entry {
        Some(entry) => {
            let mut image = decode(archive, asset, entry, rgb.unwrap_or_default(), what)?;
            apply(&mut image, rgb_ops);
            Some(image)
        }
        None => None,
    };
    let mut out = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let alpha = luminance(alpha_image.get_pixel(x, y).0);
            let color = match &mut rgb_image {
                Some(image) => {
                    let (source_width, source_height) = image.dimensions();
                    let sx = u64::from(x) * u64::from(source_width) / u64::from(width);
                    let sy = u64::from(y) * u64::from(source_height) / u64::from(height);
                    image
                        .get_pixel(
                            (sx as u32).min(source_width - 1),
                            (sy as u32).min(source_height - 1),
                        )
                        .0
                }
                None => [255, 255, 255, 255],
            };
            out.put_pixel(x, y, image::Rgba([color[0], color[1], color[2], alpha]));
        }
    }
    let mut png = std::io::Cursor::new(Vec::new());
    if let Err(error) = out.write_to(&mut png, image::ImageFormat::Png) {
        asset
            .warnings
            .push(format!("{what}「{alpha}」合成后无法编码：{error}"));
        return None;
    }
    let index = asset.images.len();
    asset.images.push(png.into_inner());
    asset.cache.insert(key, index);
    Some(index)
}

fn decode(
    archive: &mut Archive,
    asset: &mut Asset,
    entry: &str,
    resource: &str,
    what: &str,
) -> Option<RgbaImage> {
    let bytes = match archive.read(entry) {
        Ok(bytes) => bytes,
        Err(error) => {
            asset
                .warnings
                .push(format!("{what}「{resource}」读取失败：{error}"));
            return None;
        }
    };
    match source_format(entry, &bytes).and_then(|format| pixels(&bytes, format)) {
        Ok(image) => Some(image.into_rgba8()),
        Err(error) => {
            asset
                .warnings
                .push(format!("{what}「{resource}」无法解码：{error}"));
            None
        }
    }
}

/// 有签名时不信任扩展名。TGA 没有可靠的文件头签名，仅对包内明确的 .tga 启用标准解码器。
fn source_format(entry: &str, bytes: &[u8]) -> image::ImageResult<ImageFormat> {
    match image::guess_format(bytes) {
        Err(_)
            if entry
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("tga")) =>
        {
            Ok(ImageFormat::Tga)
        }
        result => result,
    }
}

fn pixels(bytes: &[u8], format: ImageFormat) -> image::ImageResult<image::DynamicImage> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    // 与光纬原生纹理的尺寸上限一致；保留图像库默认的内存预算。
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    reader.limits(limits);
    reader.decode()
}

fn transform(bytes: &[u8], format: ImageFormat, ops: Ops) -> Result<Vec<u8>> {
    let image = pixels(bytes, format)?;
    let mut out = std::io::Cursor::new(Vec::new());
    if ops.identity() {
        // 纯转封装不提前量化，例如 16 位灰度 TIFF 以 16 位灰度 PNG 传输。
        image.write_to(&mut out, ImageFormat::Png)?;
    } else {
        let mut rgba = image.into_rgba8();
        apply(&mut rgba, ops);
        rgba.write_to(&mut out, ImageFormat::Png)?;
    }
    Ok(out.into_inner())
}

fn apply(image: &mut RgbaImage, ops: Ops) {
    if ops.identity() {
        return;
    }
    let gamma = match ops.gamma {
        Gamma::Keep => None,
        Gamma::ToLinear => Some(table(false)),
        Gamma::ToSrgb => Some(table(true)),
    };
    for pixel in image.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let mut rgb = [r, g, b];
        if ops.invert {
            rgb = rgb.map(|c| 255 - c);
        }
        if let Some(gamma) = &gamma {
            rgb = rgb.map(|c| gamma[usize::from(c)]);
        }
        pixel.0 = [rgb[0], rgb[1], rgb[2], a];
    }
}

/// 8 位 sRGB ↔ 线性查表；`encode` 为真时线性 → sRGB。
fn table(encode: bool) -> [u8; 256] {
    let mut out = [0u8; 256];
    for (value, slot) in out.iter_mut().enumerate() {
        let v = value as f32 / 255.;
        let mapped = if encode {
            if v <= 0.0031308 {
                v * 12.92
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            }
        } else if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        };
        *slot = (mapped * 255.).round().clamp(0., 255.) as u8;
    }
    out
}

/// 灰度遮罩取亮度；D5 的单通道贴图本来就是 R=G=B。
fn luminance(pixel: [u8; 4]) -> u8 {
    (0.2126 * f32::from(pixel[0]) + 0.7152 * f32::from(pixel[1]) + 0.0722 * f32::from(pixel[2]))
        .round()
        .clamp(0., 255.) as u8
}
