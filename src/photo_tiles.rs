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
        let halo = if s.denoise || s.enhanced { 96 } else { 16 };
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
    pub fn push(&mut self, px: &[f32], dest: &Path) -> Result<bool> {
        let region = self.current.context("已结束分块写出")?;
        match self.sink.as_mut().context("已结束分块写出")? {
            Sink::Exr(out) => out.push(region, px)?,
            Sink::Png { stream, strip } => {
                region.validate(px.len())?;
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
mod tests {
    use super::*;
    fn pixel(x: u32, y: u32) -> [f32; 3] {
        [
            (x % 251) as f32 / 256.,
            (y % 241) as f32 / 256.,
            ((x * 31 + y * 13) % 239) as f32 / 256.,
        ]
    }
    #[test]
    fn waiting_for_enhancement_does_not_restart_window() -> Result<()> {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let path = tmp.path().join("wait.exr");
        let mut t = Tiles::new(
            &path,
            [EDGE + 1, 3],
            Settings {
                enhanced: true,
                exr: true,
                ..Default::default()
            },
            false,
        )?;
        let mut calls = 0;
        assert!(t.begin_once(|_, _| anyhow::bail!("模拟失败")).is_err());
        for block in 0..2 {
            for wait in 0..8 {
                assert_eq!(
                    t.begin_once(|_, _| {
                        calls += 1;
                        Ok(())
                    })?,
                    wait == 0
                );
            }
            assert_eq!(calls, block + 1);
            assert_eq!(t.window_starts(), calls);
            let data = vec![0.; (3 * t.side * t.side) as usize];
            assert_eq!(t.push(&data, &path)?, block == 1);
        }
        Ok(())
    }
    #[test]
    fn tiled_pixel_baseline() -> Result<()> {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        for [w, h] in [[EDGE * 2, EDGE], [4097, 2161], [EDGE + 1, EDGE + 1]] {
            for halo in [16, 96] {
                let mut sinks = Vec::new();
                for exr in [false, true] {
                    let ext = if exr { "exr" } else { "png" };
                    let p = tmp.path().join(format!("{w}-{h}-{halo}.{ext}"));
                    let t = Tiles::new(
                        &p,
                        [w, h],
                        Settings {
                            exr,
                            denoise: halo == 96,
                            ..Default::default()
                        },
                        false,
                    )?;
                    sinks.push((p, t));
                }
                let side = EDGE + halo * 2;
                let mut data = vec![-1.; (side * side * 3) as usize];
                let mut hits = vec![0u8; (w * h) as usize];
                // 独立按全图像素区间生成真值；邻域哨兵不得出现在任何成片中。
                for y in (0..h).step_by(EDGE as usize) {
                    for x in (0..w).step_by(EDGE as usize) {
                        data.fill(-1.);
                        let origin = [x.saturating_sub(halo), y.saturating_sub(halo)];
                        for j in y..h.min(y + EDGE) {
                            for i in x..w.min(x + EDGE) {
                                let at = (((j - origin[1]) * side + i - origin[0]) * 3) as usize;
                                data[at..at + 3].copy_from_slice(&pixel(i, j));
                                hits[(j * w + i) as usize] += 1;
                            }
                        }
                        for (p, t) in &mut sinks {
                            assert_eq!(t.origin()?, origin);
                            assert_eq!(t.push(&data, p)?, x + EDGE >= w && y + EDGE >= h);
                        }
                    }
                }
                assert!(hits.iter().all(|n| *n == 1));
                for (p, t) in sinks {
                    let img = image::open(&p)?;
                    let exr = p.extension().unwrap() == "exr";
                    let digest = md5::compute(img.as_bytes());
                    println!("{} {digest:x}", p.file_name().unwrap().to_string_lossy());
                    assert_eq!([img.width(), img.height()], t.full());
                    if exr {
                        for (x, y, q) in img.into_rgb32f().enumerate_pixels() {
                            assert_eq!(q.0, pixel(x, y));
                        }
                    } else {
                        for (x, y, q) in img.into_rgb8().enumerate_pixels() {
                            assert_eq!(q.0, pixel(x, y).map(srgb));
                        }
                    }
                    if let Some(dir) = std::env::var_os("RAYWEFT_TILE_BASELINE") {
                        let ref_path = Path::new(&dir).join(p.file_name().unwrap());
                        if std::env::var_os("RAYWEFT_TILE_RECORD").is_some() {
                            ensure!(!ref_path.exists(), "拒绝覆盖基线");
                            std::fs::copy(&p, ref_path)?;
                        } else {
                            assert_eq!(
                                image::open(ref_path)?.as_bytes(),
                                image::open(&p)?.as_bytes(),
                                "基线不同"
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
