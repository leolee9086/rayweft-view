//! MSFT_texture_dds：只读取源文件声明的二维顶层，保留原尺寸和 alpha。
//! 不做色调映射或 gamma 变换，颜色/数据语义由材质槽决定。
use super::Plugin;
use anyhow::{Context, Result, ensure};
inventory::submit! { Plugin {
    id:"MSFT_texture_dds", title:"DDS 纹理", description:"glTF / GLB · 原尺寸二维 DDS（含 BC1–BC5、BC7）。",
    extension:Some("MSFT_texture_dds"), suffixes:&["dds"], accepts:|bytes|bytes.starts_with(b"DDS "),decode
} }
fn decode(bytes: &[u8]) -> Result<super::Texture> {
    let mut source = bytes;
    // 和 Decoder::new 一样只读一次头。让解码器持有切片副本，顶层块仍可直接引用。
    let header = dds::header::Header::read(&mut source, &Default::default())?;
    let mut d = dds::Decoder::from_header(source, header)?;
    ensure!(
        d.layout().is_texture(),
        "需要二维 DDS，不能把数组、体积或立方体当作颜色贴图"
    );
    let size = d.main_size();
    crate::texture::validate_size(size.width, size.height)?;
    let need = usize::try_from(d.surface_info().context("无顶层纹理")?.data_len())?;
    let blocks = source.get(..need).context("DDS 数据被截断")?;
    let direct = d.format() == dds::Format::BC7_UNORM
        && size.width.is_multiple_of(4)
        && size.height.is_multiple_of(4);
    ensure!(
        d.native_color().precision == dds::Precision::U8,
        "DDS {:?} 需要高精度纹理后端，拒绝截断",
        d.format()
    );
    let len = usize::try_from(size.pixels())?
        .checked_mul(4)
        .context("像素地址溢出")?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len)?;
    pixels.resize(len, 0);
    let v = dds::ImageViewMut::new(&mut pixels, size, dds::ColorFormat::RGBA_U8)
        .context("无效 DDS 行跨度")?;
    d.read_surface(v)?;
    let image =
        image::RgbaImage::from_raw(size.width, size.height, pixels).context("无效 RGBA 尺寸")?;
    let texture = super::Texture::new(image)?;
    if direct {
        return texture.with_blocks(wgpu::TextureFormat::Bc7RgbaUnormSrgb, blocks);
    }
    Ok(texture)
}

#[cfg(test)]
#[path = "../../../tests/unit/texture_plugins/dds.rs"]
mod tests;
