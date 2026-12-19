//! 增强插件可能对整窗做注意力计算；两窗即便输入重叠，也未必给出相同的显示颜色。
//! 仅在成片写出阶段混合同一全幅像素的两个估计，绝不把结果反馈给渲染器。
use super::{EDGE, FILTER_HALO, TileRegion};

#[cfg(test)]
#[path = "../../tests/unit/photo_tiles/overlap.rs"]
mod tests;

// 保留 32 像素外边界，不采信推理窗口最外缘。过渡放到新块开头，
// 已完成的块便可立即落盘，既不用回写 PNG，也无需等待下一排渲染。
const BAND: usize = 64;
const _: () = assert!(BAND <= FILTER_HALO as usize && BAND <= EDGE as usize);
type Pixel = [f32; 3];

pub(super) struct Overlap {
    full: [usize; 2],
    // 行优先写出时，只保留左窗向右伸出的条带和上一排向下伸出的条带。
    right: Vec<Pixel>,
    bottom: Vec<Pixel>,
}

fn weight(i: usize) -> f32 {
    // 在像素中心计算平滑步进。最后一块再窄，也不能把过渡压缩成一步。
    let t = (i as f32 + 0.5) / BAND as f32;
    t * t * (3.0 - 2.0 * t)
}

fn blend(dst: &mut Pixel, prev: Pixel, t: f32) {
    for (v, a) in dst.iter_mut().zip(prev) {
        *v = a + (*v - a) * t;
    }
}

impl Overlap {
    pub(super) fn new(full: [u32; 2]) -> Self {
        let [w, h] = full.map(|n| n as usize);
        let edge = EDGE as usize;
        Self {
            full: [w, h],
            right: vec![
                [0.; 3];
                if w > edge {
                    BAND * (edge + BAND).min(h)
                } else {
                    0
                }
            ],
            bottom: vec![[0.; 3]; if h > edge { BAND * w } else { 0 }],
        }
    }

    /// 调用方按布局顺序交付已校验的整窗（包含邻域），RGB 已经是显示线性值。
    pub(super) fn apply(&mut self, region: TileRegion, side: u32, rgb: &mut [f32]) {
        let [left, top] = region.offset().map(|n| n as usize);
        let [cols, rows] = region.extent().map(|n| n as usize);
        let x = region.start_x() as usize;
        let y = region.origin()[1] as usize + top;
        let [w, h] = self.full;
        let extra_x = BAND.min(w - x - cols);
        let extra_y = BAND.min(h - y - rows);
        let pixels = rgb.as_chunks_mut::<3>().0;

        // 先横向过渡，包括要留给下一排的底带。用完一行旧数据再覆盖这一行。
        if x != 0 || extra_x != 0 {
            for j in 0..rows + extra_y {
                let start = (top + j) * side as usize + left;
                let line = &mut pixels[start..start + cols + extra_x];
                let strip = &mut self.right[j * BAND..(j + 1) * BAND];
                if x != 0 {
                    for (i, (px, &prev)) in line[..cols].iter_mut().zip(strip.iter()).enumerate() {
                        blend(px, prev, weight(i));
                    }
                }
                strip[..extra_x].copy_from_slice(&line[cols..]);
            }
        }

        // 上下两行已分别做过横向过渡，四窗交点自然得到乘积权重。
        if y != 0 {
            for j in 0..BAND.min(rows) {
                let start = (top + j) * side as usize + left;
                let above = &self.bottom[j * w + x..j * w + x + cols];
                let t = weight(j);
                for (px, &prev) in pixels[start..start + cols].iter_mut().zip(above) {
                    blend(px, prev, t);
                }
            }
        }
        for j in 0..extra_y {
            let start = (top + rows + j) * side as usize + left;
            self.bottom[j * w + x..j * w + x + cols].copy_from_slice(&pixels[start..start + cols]);
        }
    }
}
