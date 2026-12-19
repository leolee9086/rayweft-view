//! 摄像窗口大画幅：光追只保留一个工作块。EXR 直接写块，PNG 每次只拼一条块带。
use crate::{
    photography::{Settings, srgb},
    tiled_exr::{TileLayout, TileRegion, TiledExr},
};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};
use tempfile::TempDir;

mod overlap;

const FILTER_HALO: u32 = 96;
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
    layout: TileLayout,
    overlap: Option<overlap::Overlap>,
    current: Option<TileRegion>,
    index: u32,
    count: u32,
    pub pilot: u32,
    pub started: bool,
    initialized: Option<u32>,
    window_starts: u32,
}
impl Tiles {
    pub fn new(path: &Path, full: [u32; 2], s: Settings, cache: bool) -> Result<Self> {
        let [w, h] = full;
        let dir = tempfile::tempdir_in(path.parent().context("无输出目录")?)?;
        let file = dir.path().join("image.partial");
        let halo = if s.denoise || s.enhanced {
            FILTER_HALO
        } else {
            16
        };
        let layout = TileLayout::new(full, EDGE, halo)?;
        let sink = if s.exr {
            Sink::Exr(TiledExr::new(&file, layout)?)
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
        Ok(Self {
            sink: Some(sink),
            dir,
            full,
            side: layout.side(),
            layout,
            overlap: s.enhanced.then(|| overlap::Overlap::new(full)),
            current: layout.region(0),
            index: 0,
            count: layout.count(),
            pilot: if cache { PILOT } else { 0 },
            started: false,
            initialized: None,
            window_starts: 0,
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
    /// 初始化与计数归属于当前画幅的块序号，而非样本数或可选增强缓冲。
    pub fn begin_once(
        &mut self,
        begin: impl FnOnce([u32; 2], [u32; 2]) -> Result<()>,
    ) -> Result<bool> {
        if self.initialized == Some(self.index) {
            return Ok(false);
        }
        begin(self.origin()?, self.full)?;
        self.initialized = Some(self.index);
        self.window_starts += 1;
        Ok(true)
    }
    pub fn window_starts(&self) -> u32 {
        self.window_starts
    }
    pub fn origin(&self) -> Result<[u32; 2]> {
        Ok(self.current.context("分块已完成")?.origin())
    }
    pub fn push(&mut self, px: &mut [f32], dest: &Path) -> Result<bool> {
        let region = self.current.context("已结束分块写出")?;
        region.validate(px.len())?;
        if let Some(overlap) = &mut self.overlap {
            overlap.apply(region, self.side, px);
        }
        match self.sink.as_mut().context("已结束分块写出")? {
            Sink::Exr(out) => out.push(region, px)?,
            Sink::Png { stream, strip } => {
                let w = self.full[0];
                let [cols, rows] = region.extent();
                let [left, top] = region.offset();
                for j in 0..rows {
                    let src = (((top + j) * self.side + left) * 3) as usize;
                    let dst = ((j * w + region.start_x()) * 3) as usize;
                    for (out, v) in strip[dst..dst + (cols * 3) as usize]
                        .iter_mut()
                        .zip(&px[src..])
                    {
                        *out = srgb(*v);
                    }
                }
                if region.last_col() {
                    stream.write_all(&strip[..(rows * w * 3) as usize])?;
                }
            }
        }
        self.index += 1;
        self.current = self.layout.region(self.index);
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

#[cfg(test)]
#[path = "../tests/unit/photo_tiles.rs"]
mod tests;
