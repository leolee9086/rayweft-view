//! MSFT_texture_dds：只读取源文件声明的二维顶层，保留原尺寸和 alpha。
//! 不做色调映射或 gamma 变换，颜色/数据语义由材质槽决定。
use super::Plugin;
use anyhow::{Context, Result, ensure};
inventory::submit! { Plugin{id:"MSFT_texture_dds",title:"DDS 纹理",description:"glTF / GLB · 原尺寸二维 DDS（含 BC1–BC5、BC7）。按扩展声明自动启用。",preview:|b|bc7_level(b).map(|(width,height,range)|super::BlockImage{size:[width,height],range,format:wgpu::TextureFormat::Bc7RgbaUnormSrgb}),decode} }
pub(crate) fn bc7_level(bytes: &[u8]) -> Option<(u32, u32, std::ops::Range<usize>)> {
    let mut src = bytes;
    let d = dds::Decoder::new(&mut src).ok()?;
    let size = d.main_size();
    if d.format() != dds::Format::BC7_UNORM
        || !d.layout().is_texture()
        || !size.width.is_multiple_of(4)
        || !size.height.is_multiple_of(4)
    {
        return None;
    }
    let len = usize::try_from(d.surface_info()?.data_len()).ok()?;
    let start = bytes.len() - src.len();
    (len <= src.len()).then(|| (size.width, size.height, start..start + len))
}
fn decode(bytes: &[u8]) -> Result<gltf::image::Data> {
    let mut source = bytes;
    let mut d = dds::Decoder::new(&mut source)?;
    ensure!(
        d.layout().is_texture(),
        "需要二维 DDS，不能把数组、体积或立方体当作颜色贴图"
    );
    let size = d.main_size();
    let need = d.surface_info().context("无顶层纹理")?.data_len();
    ensure!(need <= bytes.len() as u64, "DDS 数据被截断");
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
    Ok(gltf::image::Data {
        pixels,
        width: size.width,
        height: size.height,
        format: gltf::image::Format::R8G8B8A8,
    })
}
