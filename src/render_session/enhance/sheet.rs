//! 线性底片按整幅行序读取；首击按完成顺序追加，每个积分核心独立紧排。
//! 两者都按增强器请求的全局矩形回读，不保存窗口邻域或第二份全幅。
use super::{Schedule, byte_count};
use crate::render_session::windows::{Span, spans};
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
};

pub(super) struct Sheet {
    file: File,
    axes: [Vec<Span>; 2],
    reverse: bool,
    stride: u64,
}

pub(super) struct Writer {
    sheet: Sheet,
    written: usize,
}

/// 只有本次核心写入成功，下一次采集才能前进。
pub(super) struct Slot<'a> {
    pub spans: [Span; 2],
    writer: &'a mut Writer,
}

impl Writer {
    pub fn new(file: File, full: [u32; 2], schedule: &Schedule) -> Result<Self> {
        let axes = [spans(full[0], 0, schedule)?, spans(full[1], 1, schedule)?];
        Ok(Self {
            sheet: Sheet {
                file,
                axes,
                reverse: schedule.reverse,
                stride: 4,
            },
            written: 0,
        })
    }

    pub fn max_bytes(&self) -> u64 {
        let max = self
            .sheet
            .axes
            .each_ref()
            .map(|axis| axis.iter().map(|s| s.end - s.start).max().unwrap());
        self.sheet.bytes(max)
    }

    fn count(&self) -> usize {
        self.sheet.axes[0].len() * self.sheet.axes[1].len()
    }

    pub fn next(&mut self, completed: u64) -> Result<Slot<'_>> {
        // 引擎按行推进或整体翻转，completed 从一开始。跳窗不能当成合法的下一块。
        let n = self.count();
        ensure!(
            self.written < n && completed == self.written as u64 + 1,
            "首击采集顺序与积分进度不符"
        );
        let i = if self.sheet.reverse {
            n - 1 - self.written
        } else {
            self.written
        };
        let [xs, ys] = &self.sheet.axes;
        Ok(Slot {
            spans: [xs[i % xs.len()], ys[i / xs.len()]],
            writer: self,
        })
    }

    pub fn finish(self) -> Result<Sheet> {
        ensure!(self.written == self.count(), "无法封存缺少核心的首击引导");
        Ok(self.sheet)
    }
}

impl Slot<'_> {
    pub fn append(self, bytes: &[u8]) -> Result<()> {
        let size = self.spans.map(|s| s.end - s.start);
        ensure!(
            self.writer.sheet.bytes(size) == bytes.len() as u64,
            "首击核心长度与采集区域不符"
        );
        self.writer.sheet.file.write_all(bytes)?;
        self.writer.written += 1;
        Ok(())
    }
}

fn overlap(axis: &[Span], start: u32, end: u32) -> &[Span] {
    &axis[axis.partition_point(|s| s.end <= start)..axis.partition_point(|s| s.start < end)]
}

impl Sheet {
    pub fn linear(file: File, full: [u32; 2]) -> Self {
        let axes = full.map(|end| {
            vec![Span {
                start: 0,
                end,
                origin: 0,
            }]
        });
        Self {
            file,
            axes,
            reverse: false,
            stride: 16,
        }
    }

    pub fn bytes(&self, size: [u32; 2]) -> u64 {
        byte_count(size, self.stride)
    }

    /// 调用者传入已经由增强网格约束的工作窗。复用线性上传区尾部作为首击的分带暂存。
    pub fn read(&mut self, [x, y]: [u32; 2], [w, h]: [u32; 2], temp: &mut [u8]) -> Result<()> {
        let (out, spare) = temp.split_at_mut(self.bytes([w, h]) as usize);
        let [xs, ys] = &self.axes;
        let [width, height] = self.axes.each_ref().map(|a| a.last().unwrap().end);
        let pixel = self.stride as usize;
        for b in overlap(ys, y, y + h) {
            let top = y.max(b.start);
            let rows = (b.end.min(y + h) - top) as usize;
            for a in overlap(xs, x, x + w) {
                let left = x.max(a.start);
                let len = (a.end.min(x + w) - left) as usize * pixel;
                let pitch = a.end - a.start;
                // 之前完整的横带 + 同带之前的核心。倒序从右下角数，核心内部仍为正向行序。
                let (bands, columns) = if self.reverse {
                    (height - b.end, width - a.end)
                } else {
                    (b.start, a.start)
                };
                let base = byte_count([width, bands], self.stride)
                    + byte_count([columns, b.end - b.start], self.stride);
                let src = base
                    + byte_count([pitch, top - b.start], self.stride)
                    + u64::from(left - a.start) * self.stride;
                let dst = ((top - y) as usize * w as usize + (left - x) as usize) * pixel;
                let region = Region {
                    offset: src,
                    pitch: pitch as usize * pixel,
                    width: len,
                    rows,
                };
                region.copy(&mut self.file, &mut out[dst..], w as usize * pixel, spare)?;
            }
        }
        Ok(())
    }
}

/// 同一核心与请求矩形的交集。长度、行距与偏移均以字节为单位。
struct Region {
    offset: u64,
    pitch: usize,
    width: usize,
    rows: usize,
}

impl Region {
    fn copy(
        self,
        file: &mut File,
        out: &mut [u8],
        step: usize,
        spare: &mut [u8],
    ) -> std::io::Result<()> {
        let Self {
            offset,
            pitch,
            width,
            rows,
        } = self;
        if pitch == width && step == width {
            file.seek(SeekFrom::Start(offset))?;
            return file.read_exact(&mut out[..width * rows]);
        }
        // 控制补读量时以整张请求窗为准：哪怕只跨一列，也不要为每一行单独定位。
        // 整窗远窄于源行，或线性通道已占满上传区时，才退回逐行读取。
        let band = if pitch <= 4 * step {
            (spare.len() / pitch).clamp(1, 64)
        } else {
            1
        };
        for i in (0..rows).step_by(band) {
            let n = band.min(rows - i);
            file.seek(SeekFrom::Start(offset + (i * pitch) as u64))?;
            let dst = &mut out[i * step..];
            if n == 1 {
                file.read_exact(&mut dst[..width])?;
                continue;
            }
            // 首尾行只读到交集，绝不越进下一核心。
            let buf = &mut spare[..(n - 1) * pitch + width];
            file.read_exact(buf)?;
            for (line, target) in buf.chunks(pitch).zip(dst.chunks_mut(step)) {
                target[..width].copy_from_slice(&line[..width]);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
