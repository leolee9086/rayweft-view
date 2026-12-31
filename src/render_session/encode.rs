//! 编码边界只接受一种像素视图，不能调渲染器、选择后期或把显示图逆变换成 HDR。
use super::{RenderResult, pixels};
use anyhow::{Context, Result, ensure};
use rayweft_output::Target;
use std::{fs::File, io::Write, path::Path};

pub(super) fn publish(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    Target::new_file(path)?.publish(write)
}

/// 显示成片只做 BGRA → RGB 的布局转换。输入可以是整帧，也可以按完整行分带。
pub(crate) fn png(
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
pub(crate) fn exr(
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
/// 全景显示成片：逐行重投影六个面，再按 BGRA 交给同一条 PNG 编码路径。
/// 只有一行在内存里复用，2:1 大画幅也不必整幅驻留。
pub(crate) fn equirect_png(
    file: &mut File,
    equirect: [u32; 2],
    side: u32,
    faces: &[&[u8]],
    metadata: String,
) -> Result<()> {
    let [w, _] = equirect;
    let mut row = vec![0f32; w as usize * 4];
    let mut bytes = Vec::with_capacity(w as usize * 4);
    png(file, equirect, metadata, |write| {
        for y in 0..equirect[1] {
            crate::photography::panorama::stitch_row(equirect, side, faces, y, &mut row)
                .map_err(anyhow::Error::msg)?;
            bytes.clear();
            for px in row.chunks_exact(4) {
                // 已显影的 BGRA8 保持通道顺序；png() 统一转换成 RGB。
                bytes.extend_from_slice(&[
                    px[0].round() as u8,
                    px[1].round() as u8,
                    px[2].round() as u8,
                    255,
                ]);
            }
            write(y, &bytes)?;
        }
        Ok(())
    })
}

/// 全景线性成片：同一条逐行重投影写入无损 RGB32F 扫描线。
pub(crate) fn equirect_exr(
    file: &mut File,
    equirect: [u32; 2],
    side: u32,
    faces: &[&[f32]],
    metadata: String,
) -> Result<()> {
    let w = equirect[0] as usize;
    let mut row = vec![0f32; w * 4];
    exr(file, equirect, metadata, |y, strip| {
        let rows = strip.len() / w;
        for i in 0..rows {
            crate::photography::panorama::stitch_row(equirect, side, faces, y + i as u32, &mut row)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            let dst = &mut strip[i * w..(i + 1) * w];
            for (cell, src) in dst.iter_mut().zip(row.chunks_exact(4)) {
                *cell = [src[0], src[1], src[2], src[3]];
            }
        }
        Ok(())
    })
}
