//! PNG 和 JPEG 与其他纹理提供者通过相同的注册接口发布。
use super::{Plugin, Texture};
use anyhow::Result;
use image::ImageFormat;

fn decode(bytes: &[u8], format: ImageFormat) -> Result<Texture> {
    // 在分配像素前验证尺寸。读图与色彩空间的选择相互独立。
    let reader = || image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let (width, height) = reader().into_dimensions()?;
    crate::texture::validate_size(width, height)?;
    Texture::new(reader().decode()?.into_rgba8())
}

inventory::submit! { Plugin {
    id: "image/png", title: "PNG 纹理", description: "二维 PNG，保留透明通道。",
    extension: None, suffixes: &["png"], accepts: |bytes| bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
    decode: |bytes| decode(bytes, ImageFormat::Png),
} }
inventory::submit! { Plugin {
    id: "image/jpeg", title: "JPEG 纹理", description: "二维 JPEG 颜色和数据纹理。",
    extension: None, suffixes: &["jpg", "jpeg"], accepts: |bytes| bytes.starts_with(&[255, 216, 255]),
    decode: |bytes| decode(bytes, ImageFormat::Jpeg),
} }
inventory::submit! { Plugin {
    id: "image/webp", title: "WebP 纹理", description: "WebP 图像与 EXT_texture_webp。",
    extension: Some("EXT_texture_webp"), suffixes: &["webp"],
    accepts: |bytes| bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
    decode: |bytes| decode(bytes, ImageFormat::WebP),
} }
