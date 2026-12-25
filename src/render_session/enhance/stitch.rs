//! 水平、垂直在同一全局像素上插值。只对重叠带解码 sRGB，核心逐字节直通。
use super::*;

fn linear(c: u8) -> f32 {
    let x = f32::from(c) / 255.;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(x: f32) -> u8 {
    let v = if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1. / 2.4) - 0.055
    };
    (v * 255.).round() as u8
}

pub(super) struct Stitch {
    // 只缓存一排显示字节，下一排复用；底部搭接另存线性值，四窗交点仅量化一次。
    row: Vec<u8>,
    bottom: Vec<[f32; 3]>,
    weights: Vec<f32>,
    lut: [f32; 256],
}

impl Stitch {
    pub fn new(grid: Grid) -> Self {
        let [width, _] = grid.full();
        let blend = grid.spec.blend;
        let count = if grid.axes[1].count > 1 {
            width as usize * blend as usize
        } else {
            0
        };
        Self {
            row: Vec::new(),
            bottom: vec![[0.; 3]; count],
            weights: (0..blend)
                .map(|i| {
                    let t = (i as f32 + 0.5) / blend as f32;
                    t * t * (3. - 2. * t)
                })
                .collect(),
            lut: std::array::from_fn(|i| linear(i as u8)),
        }
    }

    pub fn push(
        &mut self,
        grid: Grid,
        index: u32,
        pixels: &[u8],
        mut write: impl FnMut(u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let [col, row] = grid.indices(index);
        let [xs, ys] = grid.axes;
        let [x, y] = grid.spans(index);
        let xr = xs.output(col);
        let yr = ys.output(row);
        let w = grid.full()[0] as usize;
        let pitch = xs.work as usize;
        let blend = grid.spec.blend;
        let left = if col == 0 { 0 } else { blend };
        let top = if row == 0 { 0 } else { blend };
        let next = if row + 1 == ys.count {
            yr.end
        } else {
            yr.end - blend
        };
        if col == 0 {
            self.row.resize((yr.end - yr.start) as usize * w * 4, 0);
        }
        let decode = |p: &[u8]| [0, 1, 2].map(|i| self.lut[p[i] as usize]);
        let mix = |a: [f32; 3], b: [f32; 3], t: f32| {
            std::array::from_fn::<_, 3, _>(|i| a[i] + t * (b[i] - a[i]))
        };
        for gy in yr.clone() {
            let sy = (gy - y.origin) as usize * pitch + (xr.start - x.origin) as usize;
            let sx = xr.len();
            let src = &pixels[sy * 4..(sy + sx) * 4];
            let dy = gy - yr.start;
            let dx = xr.start as usize;
            let offset = dy as usize * w + dx;
            let dst = &mut self.row[offset * 4..(offset + sx) * 4];
            // 右侧过渡需等下一窗完成横向混合，再与上一排混合。
            let keep = if col + 1 == xs.count {
                0
            } else {
                blend as usize
            };
            let commit = sx - keep;
            let touched = if dy < top || gy >= next {
                commit
            } else {
                left as usize
            };
            for i in 0..touched {
                let p = &mut dst[4 * i..4 * i + 4];
                let mut v = decode(&src[4 * i..4 * i + 4]);
                if i < left as usize {
                    v = mix(decode(p), v, self.weights[i]);
                }
                if dy < top {
                    v = mix(
                        self.bottom[dy as usize * w + dx + i],
                        v,
                        self.weights[dy as usize],
                    );
                }
                if gy >= next {
                    self.bottom[(gy - next) as usize * w + dx + i] = v;
                } else {
                    p[..3].copy_from_slice(&v.map(encode));
                    p[3] = 255;
                }
            }
            dst[touched * 4..].copy_from_slice(&src[touched * 4..]);
        }
        if col + 1 == xs.count {
            write(yr.start, &self.row[..(next - yr.start) as usize * w * 4])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corner_blends_four_estimates_once_in_display_linear_space() -> Result<()> {
        let grid = Grid::new(
            [13, 13],
            TileSpec {
                limit: [9; 2],
                alignment: 1,
                halo: 1,
                blend: 1,
                guide: TileGuide::None,
            },
        )?;
        assert_eq!(grid.count(), [2, 2]);
        let mut s = Stitch::new(grid);
        let mut out = Vec::new();
        for index in 0..4 {
            let color = if index == 3 { 255 } else { 0 };
            let input = [color, color, color, 255].repeat(81);
            s.push(grid, index, &input, |y, data| {
                assert_eq!(y as usize * 13 * 4, out.len());
                out.extend_from_slice(data);
                Ok(())
            })?;
        }
        assert_eq!(out.len(), 13 * 13 * 4);
        assert_eq!(out[4 * (6 * 13 + 6)], 137);
        assert_eq!(out[4 * (6 * 13 + 7)], 188);
        assert_eq!(out[4 * (7 * 13 + 7)], 255);
        Ok(())
    }

    #[test]
    fn global_ramp_survives_all_seams_with_or_without_overlap() -> Result<()> {
        for blend in [0, 1, 8] {
            let grid = Grid::new(
                [143, 97],
                TileSpec {
                    limit: [47, 44],
                    alignment: 4,
                    halo: 5,
                    blend,
                    guide: TileGuide::None,
                },
            )?;
            let mut s = Stitch::new(grid);
            let mut end = 0;
            let [w, h] = grid.work();
            for index in 0..grid.count().into_iter().product() {
                let [x, y] = grid.spans(index);
                let input: Vec<u8> = (0..w * h)
                    .flat_map(|i| [(x.origin + i % w) as u8, (y.origin + i / w) as u8, 127, 255])
                    .collect();
                s.push(grid, index, &input, |first, data| {
                    assert_eq!(first, end);
                    for (i, &p) in data.as_chunks::<4>().0.iter().enumerate() {
                        assert_eq!(
                            p,
                            [(i % 143) as u8, (first + i as u32 / 143) as u8, 127, 255]
                        );
                    }
                    end += (data.len() / (4 * 143)) as u32;
                    Ok(())
                })?;
            }
            assert_eq!(end, 97);
        }
        Ok(())
    }
}
