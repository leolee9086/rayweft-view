//! 编码边界只接受一种像素视图，不能调渲染器、选择后期或把显示图逆变换成 HDR。
use super::{RenderResult, pixels};
use anyhow::{Context, Result, ensure};
use rayweft_output::Target;
use std::{fs::File, io::Write, path::Path};

pub(super) fn publish(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    Target::new_file(path)?.publish(write)
}

/// 显示成片只做 BGRA → RGB 的布局转换。输入可以是整帧，也可以按完整行分带。
pub(super) fn png(
    file: &mut File,
    [w, h]: [u32; 2],
    metadata: String,
    supply: impl FnOnce(&mut dyn FnMut(u32, &[u8]) -> Result<()>) -> Result<()>,
) -> Result<()> {
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_color(png::ColorType::Rgb);
    enc.set_compression(png::Compression::Fast);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    enc.add_itxt_chunk("Rayweft".into(), metadata)?;
    let mut writer = enc.write_header()?;
    let mut stream = writer.stream_writer()?;
    let mut row = vec![0; w as usize * 3];
    let stride = w as usize * 4;
    let mut next = 0;
    supply(&mut |y, bytes| {
        ensure!(
            y == next && bytes.len() % stride == 0 && bytes.len() <= (h - next) as usize * stride,
            "显示成片的行不连续或超过画幅"
        );
        for line in bytes.chunks_exact(stride) {
            // 输入已按整行校验，目标按宽度精确分配；每次转换一个完整 BGRA 像素。
            let rgb = row.as_chunks_mut::<3>().0;
            for (dst, &[b, g, r, _]) in rgb.iter_mut().zip(line.as_chunks::<4>().0) {
                *dst = [r, g, b];
            }
            stream.write_all(&row)?;
            next += 1;
        }
        Ok(())
    })?;
    ensure!(next == h, "显示成片缺行");
    stream.finish()?;
    writer.finish()?;
    Ok(())
}

/// 所有尺寸用同一组无损 RGB32F 扫描线；逐 16 行取数。读取失败时不允许填黑或发布残缺文件。
pub(super) fn exr(
    file: &mut File,
    [w, h]: [u32; 2],
    metadata: String,
    mut read: impl FnMut(u32, &mut [[f32; 4]]) -> std::io::Result<()>,
) -> Result<()> {
    use exr::{
        block::{self, UncompressedBlock, writer::ChunksWriter},
        meta::{BlockDescription, header::Header},
        prelude::{ChannelDescription, Compression, LineOrder, SampleType, Text},
    };
    let channels = ["B", "G", "R"]
        .into_iter()
        .map(|name| ChannelDescription::named(name, SampleType::F32))
        .collect();
    let mut header = Header::new("Rayweft".into(), (w as usize, h as usize), channels)
        .with_encoding(
            Compression::ZIP16,
            BlockDescription::ScanLines,
            LineOrder::Increasing,
        );
    header.own_attributes.layer_name = None;
    header.own_attributes.comments =
        Some(Text::new_or_none(metadata).context("EXR 显影属性不可表示")?);
    let mut out = std::io::BufWriter::new(file);
    block::write(
        &mut out,
        [header].into_iter().collect(),
        true,
        |meta, writer| {
            let mut compressor = writer.sequential_blocks_compressor(&meta);
            let mut strip = Vec::new();
            for (ordinal, index) in block::enumerate_ordered_header_block_indices(&meta.headers) {
                strip.resize(index.pixel_size.area(), [0f32; 4]);
                read(index.pixel_position.y() as u32, &mut strip)?;
                let mut data = Vec::with_capacity(strip.len() * 12);
                for row in strip.chunks_exact(w as usize) {
                    for c in [2, 1, 0] {
                        for pixel in row {
                            if !pixel[c].is_finite() {
                                return Err(exr::error::Error::Invalid(
                                    "线性成片有非有限值".into(),
                                ));
                            }
                            data.extend_from_slice(&pixel[c].to_ne_bytes());
                        }
                    }
                }
                compressor.compress_block(ordinal, UncompressedBlock { index, data })?;
            }
            Ok(())
        },
    )?;
    out.flush()?;
    Ok(())
}

impl RenderResult {
    pub fn save_png(&self, path: &Path) -> Result<()> {
        self.publish_png(&Target::new_file(path)?)
    }
    pub fn publish_png(&self, target: &Target) -> Result<()> {
        self.ensure_ready()?;
        target.publish(|file| {
            png(file, self.size(), self.metadata().to_string(), |write| {
                if let Some(disk) = &self.pixels.disk {
                    return disk.strips(write);
                }
                pixels::read(&self.device, &self.queue, self.display(), |bytes| {
                    write(0, bytes)
                })
            })
        })
    }
    pub fn save_linear(&self, path: &Path) -> Result<()> {
        self.publish_linear(&Target::new_file(path)?)
    }
    pub fn publish_linear(&self, target: &Target) -> Result<()> {
        self.ensure_ready()?;
        self.plan.require_linear()?;
        if let Some(disk) = &self.pixels.disk {
            let mut linear = disk.linear()?;
            return target.publish(|file| {
                exr(
                    file,
                    self.size(),
                    self.metadata().to_string(),
                    |y, strip| super::disk::read_rows(&mut linear, self.size()[0], y, strip),
                )
            });
        }
        let hdr = self
            .pixels
            .linear
            .as_ref()
            .context("该成片仅有显示图，不能导出线性 HDR")?;
        pixels::read(&self.device, &self.queue, hdr, |bytes| {
            target.publish(|file| {
                let src: &[[f32; 4]] = bytemuck::cast_slice(bytes);
                exr(
                    file,
                    self.size(),
                    self.metadata().to_string(),
                    |y, strip| {
                        let offset = y as usize * self.size()[0] as usize;
                        strip.copy_from_slice(&src[offset..offset + strip.len()]);
                        Ok(())
                    },
                )
            })
        })
    }
}
