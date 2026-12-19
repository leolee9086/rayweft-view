use super::*;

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
