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

#[test]
fn bc7_keeps_exact_top_level() -> Result<()> {
    // DX10 头后是一个 4×4 BC7 块，附加的 2×2 mip 不应串入直传数据。
    let mut h = [0u32; 37];
    h[..8].copy_from_slice(&[u32::from_le_bytes(*b"DDS "), 124, 0xa1007, 4, 4, 16, 0, 2]);
    h[19..22].copy_from_slice(&[32, 4, u32::from_le_bytes(*b"DX10")]);
    h[27] = 0x401008;
    h[32..].copy_from_slice(&[98, 3, 0, 1, 0]);
    let mut bytes = bytemuck::cast_slice::<u32, u8>(&h).to_vec();
    let mut top = [0u8; 16];
    top[0] = 0x40; // BC7 mode 6，两端点均为全零。
    bytes.extend(top);
    assert!(decode(&bytes[..bytes.len() - 1]).is_err());
    bytes.extend([0xff; 16]);
    let texture = decode(&bytes)?;
    assert_eq!(texture.dimensions(), (4, 4));
    assert!(texture.pixels().as_raw().iter().all(|&v| v == 0));
    let blocks = texture.blocks.as_ref().context("未保留 BC7")?;
    assert_eq!(blocks.format, wgpu::TextureFormat::Bc7RgbaUnormSrgb);
    assert_eq!(&*blocks.bytes, &top);
    Ok(())
}
