//! 摄像窗口大画幅：光追只保留一个工作块。EXR 直接写块，PNG 每次只拼一条块带。
use crate::{
    photography::{Settings, srgb},
    tiled_exr::TiledExr,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};
use tempfile::TempDir;

pub const EDGE: u32 = 768;
const PILOT: u32 = 32;
pub fn tiled([w, h]: [u32; 2]) -> bool {
    u64::from(w) * u64::from(h) > 4_194_304 || w.max(h) > 4096
}

enum Sink {
    Exr(TiledExr),
    Png {
        stream: Box<png::StreamWriter<'static, BufWriter<File>>>,
        strip: Vec<u8>,
    },
}
pub struct Tiles {
    // 文件句柄必须先于临时目录释放，尤其在 Windows 上。
    sink: Option<Sink>,
    dir: TempDir,
    full: [u32; 2],
    pub side: u32,
    halo: u32,
    nx: u32,
    index: u32,
    count: u32,
    pub pilot: u32,
    pub started: bool,
}
impl Tiles {
    pub fn new(path: &Path, full: [u32; 2], s: Settings, cache: bool) -> Result<Self> {
        let [w, h] = full;
        let dir = tempfile::tempdir_in(path.parent().context("无输出目录")?)?;
        let file = dir.path().join("image.partial");
        let sink = if s.exr {
            Sink::Exr(TiledExr::new(&file, full, EDGE)?)
        } else {
            let mut enc = png::Encoder::new(BufWriter::new(File::create_new(file)?), w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            Sink::Png {
                stream: Box::new(enc.write_header()?.into_stream_writer()?),
                strip: vec![0; (w * EDGE.min(h) * 3) as usize],
            }
        };
        let nx = w.div_ceil(EDGE);
        // 真实邻域而非拼缝混色。神经处理需要更宽的上下文，偏移与块边按 16 对齐。
        let halo = if s.denoise || s.enhanced { 96 } else { 16 };
        Ok(Self {
            sink: Some(sink),
            dir,
            full,
            side: EDGE + 2 * halo,
            halo,
            nx,
            index: 0,
            count: nx * h.div_ceil(EDGE),
            pilot: if cache { PILOT } else { 0 },
            started: false,
        })
    }
    pub fn progress(&self, done: u32, frames: u32) -> (u64, u64) {
        (
            u64::from(self.index) * u64::from(frames) + u64::from(done),
            u64::from(self.count) * u64::from(frames),
        )
    }
    pub fn full(&self) -> [u32; 2] {
        self.full
    }
    pub fn origin(&self) -> [u32; 2] {
        [
            (self.index % self.nx * EDGE).saturating_sub(self.halo),
            (self.index / self.nx * EDGE).saturating_sub(self.halo),
        ]
    }
    pub fn push(&mut self, px: &[f32], dest: &Path) -> Result<bool> {
        let x = self.index % self.nx;
        let y = self.index / self.nx;
        let [ox, oy] = self.origin();
        let left = x * EDGE - ox;
        let top = y * EDGE - oy;
        let [w, h] = self.full;
        match self.sink.as_mut().context("已结束分块写出")? {
            Sink::Exr(out) => out.push(x, y, px, self.side, [left, top])?,
            Sink::Png { stream, strip } => {
                let cols = EDGE.min(w - x * EDGE);
                let rows = EDGE.min(h - y * EDGE);
                for j in 0..rows {
                    let src = (((top + j) * self.side + left) * 3) as usize;
                    let dst = ((j * w + x * EDGE) * 3) as usize;
                    for (out, v) in strip[dst..dst + (cols * 3) as usize]
                        .iter_mut()
                        .zip(&px[src..])
                    {
                        *out = srgb(*v);
                    }
                }
                if x + 1 == self.nx {
                    stream.write_all(&strip[..(rows * w * 3) as usize])?;
                }
            }
        }
        self.index += 1;
        if self.index < self.count {
            return Ok(false);
        }
        match self.sink.take().context("缺少输出")? {
            Sink::Exr(out) => out.finish()?,
            Sink::Png { stream, .. } => stream.finish()?,
        }
        // 同目录完成发布，不覆盖渲染期间出现的同名文件。
        let pending = self.dir.path().join("image.partial");
        ensure!(!dest.try_exists()?, "目标文件已经存在");
        tempfile::TempPath::try_from_path(pending)?.persist_noclobber(dest)?;
        Ok(true)
    }
}
