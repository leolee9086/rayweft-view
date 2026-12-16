//! 单层无损 RGB32F OpenEXR，ONE_LEVEL、无压缩。仅保留当前块和 64 位偏移表。
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
    path::Path,
};
/// 所有成片路径共用的整数像素布局。只有这里裁定末行、末列和边界邻域。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TileLayout {
    full: [u32; 2],
    edge: u32,
    halo: u32,
    nx: u32,
    count: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct TileRegion {
    layout: TileLayout,
    index: [u32; 2],
    origin: [u32; 2],
    offset: [u32; 2],
    extent: [u32; 2],
}
impl TileLayout {
    pub fn new(full: [u32; 2], edge: u32, halo: u32) -> Result<Self> {
        let [w, h] = full;
        ensure!(edge > 0 && w > 0 && h > 0, "空画幅或块");
        let nx = w.div_ceil(edge);
        let count = nx
            .checked_mul(h.div_ceil(edge))
            .ok_or_else(|| anyhow::anyhow!("块数溢出"))?;
        ensure!(
            edge.checked_add(halo)
                .and_then(|v| v.checked_add(halo))
                .is_some(),
            "邻域溢出"
        );
        Ok(Self {
            full,
            edge,
            halo,
            nx,
            count,
        })
    }
    pub fn count(self) -> u32 {
        self.count
    }
    pub fn side(self) -> u32 {
        self.edge + 2 * self.halo
    }
    pub fn region(self, id: u32) -> Option<TileRegion> {
        if id >= self.count {
            return None;
        }
        let index = [id % self.nx, id / self.nx];
        let start = index.map(|v| v * self.edge);
        let origin = start.map(|v| v.saturating_sub(self.halo));
        let offset = start.map(|v| v.min(self.halo));
        let extent = std::array::from_fn(|k| self.edge.min(self.full[k] - start[k]));
        Some(TileRegion {
            layout: self,
            index,
            origin,
            offset,
            extent,
        })
    }
}
impl TileRegion {
    pub fn origin(self) -> [u32; 2] {
        self.origin
    }
    pub fn offset(self) -> [u32; 2] {
        self.offset
    }
    pub fn extent(self) -> [u32; 2] {
        self.extent
    }
    pub fn start_x(self) -> u32 {
        self.origin[0] + self.offset[0]
    }
    pub fn last_col(self) -> bool {
        self.index[0] + 1 == self.layout.nx
    }
    pub fn validate(self, len: usize) -> Result<()> {
        let [x, y] = self.index;
        let l = self.layout;
        let side = l.side();
        ensure!(
            x < l.nx
                && y < l.full[1].div_ceil(l.edge)
                && self.offset.iter().all(|v| *v <= side - l.edge)
                && (side as usize)
                    .checked_mul(side as usize)
                    .and_then(|n| n.checked_mul(3))
                    == Some(len),
            "非法块"
        );
        Ok(())
    }
}
pub struct TiledExr {
    out: BufWriter<File>,
    table: u64,
    offsets: Vec<u64>,
    layout: TileLayout,
}
fn attr(out: &mut impl Write, name: &str, kind: &str, bytes: &[u8]) -> Result<()> {
    write!(out, "{name}\0{kind}\0")?;
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(bytes)?;
    Ok(())
}
impl TiledExr {
    /// 只交接已回读的 RGB，GPU 状态始终归生产线程。零容量通道让写线程最多
    /// 持有上一块；磁盘变慢时生产者在下一次交接等待，不随画幅增大积压。
    pub fn pipeline(
        mut self,
        produce: impl FnOnce(&mut dyn FnMut(TileRegion, Vec<f32>) -> Result<()>) -> Result<()>,
    ) -> Result<()> {
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::sync_channel::<(TileRegion, Vec<f32>)>(0);
            let worker = std::thread::Builder::new()
                .name("exr-writer".into())
                .spawn_scoped(scope, move || -> Result<Self> {
                    for (region, rgb) in rx {
                        self.push(region, &rgb)?;
                    }
                    Ok(self)
                })?;
            let result = produce(&mut |region, rgb| {
                tx.send((region, rgb))
                    .map_err(|_| anyhow::anyhow!("分块写入线程已停止"))
            });
            drop(tx);
            // 交接失败时优先报告真实写盘错误。取消时同样收回线程，不发布半成品。
            let writer = worker
                .join()
                .map_err(|_| anyhow::anyhow!("分块写入线程异常退出"))??;
            result?;
            writer.finish()
        })
    }
    pub fn new(path: &Path, layout: TileLayout) -> Result<Self> {
        let [w, h] = layout.full;
        let tile = layout.edge;
        let mut out = BufWriter::with_capacity(1 << 20, File::create_new(path)?);
        out.write_all(&20000630u32.to_le_bytes())?;
        out.write_all(&0x202u32.to_le_bytes())?;
        let mut channels = Vec::new();
        for name in b"BGR" {
            channels.extend([*name, 0]);
            for n in [2u32, 0, 1, 1] {
                channels.extend(n.to_le_bytes());
            }
        }
        channels.push(0);
        attr(&mut out, "channels", "chlist", &channels)?;
        attr(&mut out, "compression", "compression", &[0])?;
        let rect = [0u32, 0, w - 1, h - 1].map(u32::to_le_bytes).concat();
        for key in ["dataWindow", "displayWindow"] {
            attr(&mut out, key, "box2i", &rect)?;
        }
        attr(&mut out, "lineOrder", "lineOrder", &[2])?;
        attr(&mut out, "pixelAspectRatio", "float", &1f32.to_le_bytes())?;
        attr(&mut out, "screenWindowCenter", "v2f", &[0; 8])?;
        attr(&mut out, "screenWindowWidth", "float", &1f32.to_le_bytes())?;
        let mut desc = [0u8; 9];
        desc[..4].copy_from_slice(&tile.to_le_bytes());
        desc[4..8].copy_from_slice(&tile.to_le_bytes());
        attr(&mut out, "tiles", "tiledesc", &desc)?;
        out.write_all(&[0])?;
        let table = out.stream_position()?;
        let offsets = vec![0u64; layout.count() as usize];
        out.seek(SeekFrom::Current((offsets.len() * 8) as i64))?;
        Ok(Self {
            out,
            table,
            offsets,
            layout,
        })
    }
    pub fn push(&mut self, region: TileRegion, rgb: &[f32]) -> Result<()> {
        ensure!(region.layout == self.layout, "输出布局不匹配");
        region.validate(rgb.len())?;
        let [x, y] = region.index;
        let [left, top] = region.offset;
        let [w, h] = region.extent;
        let side = self.layout.side();
        let off = &mut self.offsets[(y * self.layout.nx + x) as usize];
        ensure!(*off == 0, "重复块");
        *off = self.out.stream_position()?;

        for val in [x, y, 0, 0, 12 * w * h] {
            self.out.write_all(&val.to_le_bytes())?;
        }
        let mut row = Vec::with_capacity((12 * w) as usize);
        for line in rgb
            .chunks_exact(3 * side as usize)
            .skip(top as usize)
            .take(h as usize)
        {
            row.clear();
            for channel in [2, 1, 0] {
                for px in line
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .skip(left as usize)
                    .take(w as usize)
                {
                    row.extend(px[channel].to_le_bytes());
                }
            }
            self.out.write_all(&row)?;
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        ensure!(self.offsets.iter().all(|&n| n != 0), "存在未完成块");
        self.out.seek(SeekFrom::Start(self.table))?;
        for n in self.offsets {
            self.out.write_all(&n.to_le_bytes())?;
        }
        self.out.flush()?;
        self.out.get_ref().sync_all()?;
        Ok(())
    }
}
#[test]
fn exr_rejects_invalid_tiles() -> Result<()> {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let layout = TileLayout::new([5, 5], 4, 1)?;
    let mut out = TiledExr::new(&d.path().join("test.exr"), layout)?;
    let data = [0.; 108];
    let last = layout.region(3).unwrap();
    assert_eq!(last.extent(), [1, 1]);
    assert!(layout.region(4).is_none());
    assert!(out.push(last, &data[..107]).is_err());
    assert!(
        out.push(TileLayout::new([6, 6], 4, 1)?.region(3).unwrap(), &data)
            .is_err()
    );
    out.push(last, &data)?;
    assert!(out.push(last, &data).is_err());
    assert!(out.finish().is_err());
    Ok(())
}
