//! 只对照刚刚完成的两遍原始均值。文件中已去掉保护带，坐标都是完整画幅的像素。
use super::{TileIndex, TileLayout};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const RADIUS: u32 = 4;

/// 只在真实内缝两侧标记；短尾截到画幅内。横纵两组一维标记取或，交点只计一次。
fn seam_axis(length: u32, edges: [u32; 2]) -> Vec<bool> {
    let mut mask = vec![false; length as usize];
    for edge in edges {
        for p in (edge..length).step_by(edge as usize) {
            let start = p.saturating_sub(RADIUS);
            let end = p.saturating_add(RADIUS).min(length);
            mask[start as usize..end as usize].fill(true);
        }
    }
    mask
}

/// 两种网格的水平边界把画面分成条带。每遍只保留当前条带内一块的连续行。
/// 横向遇到另一遍的块界时复用未消费的列，既不重复读取，也不用缓存一整排块。
struct BandReader<'a> {
    file: File,
    index: &'a TileIndex,
    samples: Vec<[u8; 4]>,
    width: usize,
}

impl<'a> BandReader<'a> {
    fn open(path: &Path, index: &'a TileIndex) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("打开分块对照 {}", path.display()))?;
        ensure!(
            file.metadata()?.len() == index.len,
            "分块文件长度不符：{}",
            path.display()
        );
        Ok(Self {
            file,
            index,
            samples: Vec::new(),
            width: 0,
        })
    }

    fn load(&mut self, x: u32, y: u32, rows: u32) -> Result<()> {
        let TileLayout { edge, nx, .. } = self.index.layout;
        let id = (y / edge) * nx + x / edge;
        let tile = self.index.layout.region(id).context("对照块越界")?;
        let [tx, ty] = tile.index;
        let [w, h] = tile.extent;
        let start = self.index.offsets[id as usize];
        let line = y % edge;
        // 块头为 x、y、两个层级号及数据字节数。每个块首次读取时只核对一次。
        if line == 0 {
            self.file.seek(SeekFrom::Start(start))?;
            let mut header = [[0u8; 4]; 5];
            self.file.read_exact(header.as_flattened_mut())?;
            ensure!(
                header.map(u32::from_le_bytes) == [tx, ty, 0, 0, 12 * w * h],
                "分块头或数据长度不符：({tx}, {ty})"
            );
        } else {
            self.file.seek(SeekFrom::Start(
                start + 20 + 12 * u64::from(w) * u64::from(line),
            ))?;
        }
        self.width = w as usize;
        self.samples.resize(self.width * 3 * rows as usize, [0; 4]);
        self.file.read_exact(self.samples.as_flattened_mut())?;
        Ok(())
    }

    /// 本写入器的每一行依次是 B、G、R 三个平面；三个通道等权比较。
    fn pixel(&self, col: usize, row: usize) -> [f64; 3] {
        std::array::from_fn(|c| {
            let sample = self.samples[(row * 3 + c) * self.width + col];
            f64::from(f32::from_le_bytes(sample))
        })
    }
}

#[derive(Default)]
struct Errors {
    pixels: u64,
    changed_pixels: u64,
    changed_channels: u64,
    sum_sq: f64,
    max_abs: f64,
}

impl Errors {
    fn add(&mut self, a: [f64; 3], b: [f64; 3]) -> Result<()> {
        let mut changed = 0;
        for (left, right) in a.into_iter().zip(b) {
            // 先扩展到双精度再相减，两个有限的极端 f32 值也不会溢出。
            let error = (left - right).abs();
            ensure!(error.is_finite(), "原始分块存在非有限辐亮度");
            changed += u64::from(error != 0.);
            self.sum_sq += error * error;
            self.max_abs = self.max_abs.max(error);
        }
        self.changed_channels += changed;
        self.changed_pixels += u64::from(changed != 0);
        self.pixels += 1;
        Ok(())
    }

    fn combined(&self, other: &Self) -> Self {
        Self {
            pixels: self.pixels + other.pixels,
            changed_pixels: self.changed_pixels + other.changed_pixels,
            changed_channels: self.changed_channels + other.changed_channels,
            sum_sq: self.sum_sq + other.sum_sq,
            max_abs: self.max_abs.max(other.max_abs),
        }
    }

    fn report(&self) -> Value {
        if self.pixels == 0 {
            return Value::Null;
        }
        json!({
            "pixels": self.pixels, "changed_pixels": self.changed_pixels,
            "changed_channels": self.changed_channels, "equal": self.changed_pixels == 0,
            "max_abs": self.max_abs, "rmse": (self.sum_sq / (3 * self.pixels) as f64).sqrt(),
        })
    }
}

impl TileIndex {
    pub fn compare(
        &self,
        path: &Path,
        other: &Self,
        other_path: &Path,
        stop: &AtomicBool,
    ) -> Result<Value> {
        ensure!(self.layout.full == other.layout.full, "分块对照画幅不一致");
        let [w, h] = self.layout.full;
        let edges = [self.layout.edge, other.layout.edge];
        let (xs, ys) = (seam_axis(w, edges), seam_axis(h, edges));
        let mut a = BandReader::open(path, self)?;
        let mut b = BandReader::open(other_path, other)?;
        let mut seams = Errors::default();
        let mut interior = Errors::default();
        // 矩形的右边和下边取两套网格中更近的边界，两遍的有效区都不会跨块。
        let span = |p: u32, end: u32| {
            edges
                .into_iter()
                .fold(end - p, |len, edge| len.min(edge - p % edge))
        };
        let mut y = 0;
        while y < h {
            let rows = span(y, h);
            let mut x = 0;
            while x < w {
                ensure!(!stop.load(Ordering::Acquire), "已取消");
                let cols = span(x, w);
                let [ax, bx] = edges.map(|edge| (x % edge) as usize);
                if ax == 0 {
                    a.load(x, y, rows)?;
                }
                if bx == 0 {
                    b.load(x, y, rows)?;
                }
                for (j, &horizontal) in ys[y as usize..(y + rows) as usize].iter().enumerate() {
                    for (i, &vertical) in xs[x as usize..(x + cols) as usize].iter().enumerate() {
                        let stats = if horizontal || vertical {
                            &mut seams
                        } else {
                            &mut interior
                        };
                        stats
                            .add(a.pixel(ax + i, j), b.pixel(bx + i, j))
                            .with_context(|| {
                                format!("对照像素 ({}, {})", x as usize + i, y as usize + j)
                            })?;
                    }
                }
                x += cols;
            }
            y += rows;
        }
        Ok(json!({
            "seam_radius": RADIUS, "full": seams.combined(&interior).report(),
            "seams": seams.report(), "interior": interior.report(),
        }))
    }
}
