//! 导入边界统一方向和格式。文档、历史与 SVG 只需保留规范 PNG；
//! 封口快照按需解码并共享活跃的像素。
use super::Pattern;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
    sync::{Arc, Mutex, Weak},
};

#[derive(Debug)]
pub(super) struct Tile {
    pub png: Vec<u8>,
    pub pixels: [u32; 2],
    pub size_m: [f64; 2],
    decoded: Mutex<Weak<image::RgbaImage>>,
}

// 缓存随来源共享，命中、释放都不能改变文档相等性和撤销语义。
impl PartialEq for Tile {
    fn eq(&self, other: &Self) -> bool {
        self.pixels == other.pixels && self.size_m == other.size_m && self.png == other.png
    }
}

impl Tile {
    pub(super) fn decoded(&self) -> Result<Arc<image::RgbaImage>> {
        // 预览和摄影可能同时首次求值。每个来源各有一把锁，冷启动只解一次。
        // 最后一份封口释放后，撤销栈里的 Weak 不保留 RGBA 大缓冲区。
        let mut cached = self
            .decoded
            .lock()
            .map_err(|_| anyhow::anyhow!("截面图片缓存不可用"))?;
        if let Some(image) = cached.upgrade() {
            return Ok(image);
        }
        let rgba = image::load_from_memory_with_format(&self.png, ImageFormat::Png)?.into_rgba8();
        let image = Arc::new(rgba);
        *cached = Arc::downgrade(&image);
        Ok(image)
    }
}

impl Pattern {
    pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
    pub const DEFAULT_WIDTH_M: f64 = 1.;

    pub fn read_image(path: &Path, width_m: f64) -> Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)
            .context("无法打开截面图片")?
            .take(Self::MAX_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::image(&bytes, width_m)
    }

    /// 内联输入和存档分别在解码前限制文本与二进制长度。存档只接受声明的 PNG。
    pub fn inline_image(data: &str, width_m: f64) -> Result<Self> {
        let bytes = decode(data)?;
        Self::image(&bytes, width_m)
    }

    pub(crate) fn stored_png(data: &str, width_m: f64) -> Result<Self> {
        let bytes = decode(data)?;
        ensure!(
            image::guess_format(&bytes)? == ImageFormat::Png,
            "截面图片存档不是 PNG"
        );
        Self::image(&bytes, width_m)
    }

    pub fn image(bytes: &[u8], width_m: f64) -> Result<Self> {
        ensure!(
            width_m.is_finite() && width_m > 0.,
            "截面图片宽度须为正的有限米数"
        );
        ensure!(bytes.len() <= Self::MAX_IMAGE_BYTES, "截面图片超过 64 MiB");
        let format = image::guess_format(bytes).context("无法识别截面图片")?;
        ensure!(
            matches!(
                format,
                ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
            ),
            "截面图片仅支持 PNG、JPEG、WebP"
        );
        // 先查文件头，限制单边、总像素及解码器的临时分配。细长图不按正方形估算。
        let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
        let mut limits = Limits::default();
        limits.max_alloc = Some(256 << 20);
        reader.limits(limits);
        let mut decoder = reader.into_decoder().context("读取截面图片头")?;
        let (w, h) = decoder.dimensions();
        crate::texture::validate_size(w, h)?;
        ensure!(
            u64::from(w) * u64::from(h) <= 4096 * 4096,
            "截面图片超过 16777216 像素"
        );
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder).context("解码截面图片")?;
        image.apply_orientation(orientation);
        let rgba = image.into_rgba8();
        ensure!(rgba.pixels().any(|p| p[3] != 0), "截面图片完全透明");
        let (w, h) = rgba.dimensions();
        let height_m = width_m * (f64::from(h) / f64::from(w));
        ensure!(
            height_m.is_finite() && height_m > 0.,
            "截面图片高度超出范围"
        );
        let mut png = Vec::new();
        rgba.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
        ensure!(
            png.len() <= Self::MAX_IMAGE_BYTES,
            "规范化后的截面图片超过 64 MiB"
        );
        let tile = Tile {
            png,
            pixels: [w, h],
            size_m: [width_m, height_m],
            decoded: Mutex::default(),
        };
        Ok(Self::from_tile(tile, width_m))
    }
}

fn decode(data: &str) -> Result<Vec<u8>> {
    ensure!(
        data.len() <= Pattern::MAX_IMAGE_BYTES.div_ceil(3) * 4,
        "截面图片超过 64 MiB"
    );
    STANDARD.decode(data).context("截面图片编码损坏")
}
