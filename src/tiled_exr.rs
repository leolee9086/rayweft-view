//! 单层无损 RGB32F OpenEXR，ONE_LEVEL、无压缩。仅保留当前块和 64 位偏移表。
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
    path::Path,
};
pub struct TiledExr {
    out: BufWriter<File>,
    table: u64,
    offsets: Vec<u64>,
    size: [u32; 2],
    tile: u32,
}
fn attr(out: &mut impl Write, name: &str, kind: &str, bytes: &[u8]) -> Result<()> {
    write!(out, "{name}\0{kind}\0")?;
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(bytes)?;
    Ok(())
}
impl TiledExr {
    pub fn new(path: &Path, size: [u32; 2], tile: u32) -> Result<Self> {
        let [w, h] = size;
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
        let offsets = vec![0u64; (w.div_ceil(tile) * h.div_ceil(tile)) as usize];
        out.seek(SeekFrom::Current((offsets.len() * 8) as i64))?;
        Ok(Self {
            out,
            table,
            offsets,
            size,
            tile,
        })
    }
    pub fn push(
        &mut self,
        x: u32,
        y: u32,
        rgb: &[f32],
        side: u32,
        [left, top]: [u32; 2],
    ) -> Result<()> {
        let t = self.tile;
        let [width, height] = self.size;
        ensure!(
            x < width.div_ceil(t)
                && y < height.div_ceil(t)
                && left + t <= side
                && top + t <= side
                && rgb.len() == (3 * side * side) as usize,
            "非法块"
        );
        let off = &mut self.offsets[(y * width.div_ceil(t) + x) as usize];
        ensure!(*off == 0, "重复块");
        *off = self.out.stream_position()?;
        let w = t.min(width - x * t);
        let h = t.min(height - y * t);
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
