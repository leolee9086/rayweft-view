//! 场景纹理不携带文件、解码器或模型句柄。像素按原始通道存储，颜色空间由材质槽决定。
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Texture {
    pub(crate) pixels: Arc<image::RgbaImage>,
    pub(crate) blocks: Option<Blocks>,
}

#[derive(Clone, Debug)]
pub(crate) struct Blocks {
    pub bytes: Arc<[u8]>,
    pub format: wgpu::TextureFormat,
}

pub fn validate_size(width: u32, height: u32) -> Result<()> {
    ensure!(
        (1..=16384).contains(&width) && (1..=16384).contains(&height),
        "纹理尺寸超出 1..=16384"
    );
    Ok(())
}

impl Texture {
    pub fn new(image: image::RgbaImage) -> Result<Self> {
        validate_size(image.width(), image.height())?;
        Ok(Self {
            pixels: Arc::new(image),
            blocks: None,
        })
    }

    pub fn pixels(&self) -> &Arc<image::RgbaImage> {
        &self.pixels
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.pixels.dimensions()
    }

    /// 可选的底色直传能力。插件提供完整顶层块，设备无法消费时使用同一份规范像素。
    pub fn with_blocks(mut self, format: wgpu::TextureFormat, bytes: &[u8]) -> Result<Self> {
        let (w, h) = self.dimensions();
        let (bw, bh) = format.block_dimensions();
        let stride = format.block_copy_size(None).context("无效纹理块格式")?;
        ensure!(
            format.is_compressed() && format.is_srgb(),
            "底色直传需要 sRGB 压缩纹理"
        );
        ensure!(w.is_multiple_of(bw) && h.is_multiple_of(bh), "纹理块未对齐");
        ensure!(
            u64::from(w / bw) * u64::from(h / bh) * u64::from(stride) == bytes.len() as u64,
            "顶层纹理块长度错误"
        );
        self.blocks = Some(Blocks {
            format,
            bytes: bytes.into(),
        });
        Ok(self)
    }
}
