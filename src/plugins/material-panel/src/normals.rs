//! 从基础色贴图推断切线空间法线。
//!
//! 推断只在用户明确点击生成时发生，拖动参数或绘制面板不会重建大图。
//! 约定与渲染器 `tangent_normal` 一致：x 沿 +u、y 沿贴图向上（绿色朝上）、z 朝外。
//! 生成的贴图与基础色同分辨率、共用材质的平铺/偏移/旋转，边缘按环绕取样，可无缝平铺。
use image::{Rgba, RgbaImage};
use std::sync::{Arc, Weak};

/// 推断参数：强度与方向。默认值本身不改动任何已有材质，只有明确点击推断才会写入法线通道。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    pub strength: f32,
    pub flip_u: bool,
    pub flip_v: bool,
}
impl Default for Tuning {
    fn default() -> Self {
        Self {
            strength: 1.0,
            flip_u: false,
            flip_v: false,
        }
    }
}
/// 强度滑块范围。
pub const STRENGTH_RANGE: std::ops::RangeInclusive<f32> = 0.05..=4.0;
/// Sobel 梯度到斜率的换算：强度 1.0 时，2 像素宽的明暗过渡约抬升 26°。
const SLOPE: f32 = 0.25;
/// 记住最近生成的贴图（按 Arc 身份），用来区分「我们推断的法线」和「用户原有的法线」。
const REMEMBER: usize = 8;

/// 面板里法线推断的界面状态。它不持有文档，也不每帧计算。
#[derive(Default)]
pub struct Panel {
    tuning: Tuning,
    generated: Vec<(Weak<RgbaImage>, Tuning)>,
}

/// 每次只缓存 Sobel 核用到的三行。查表解码 sRGB，不为每个像素计算三次幂。
fn luma_row(base: &RgbaImage, row: u32, linear: &[f32; 256], out: &mut [f32]) {
    let offset = row as usize * out.len() * 4;
    for (v, p) in out
        .iter_mut()
        .zip(base.as_raw()[offset..].as_chunks::<4>().0)
    {
        *v = 0.2126 * linear[p[0] as usize]
            + 0.7152 * linear[p[1] as usize]
            + 0.0722 * linear[p[2] as usize];
    }
}

fn encode(v: f32) -> u8 {
    ((v * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8
}

/// 由基础色推断切线空间法线：不修改输入，结果不透明。
pub fn infer(base: &RgbaImage, tuning: Tuning) -> Arc<RgbaImage> {
    let (w, h) = base.dimensions();
    if w == 0 || h == 0 {
        return Arc::new(RgbaImage::from_pixel(1, 1, Rgba([128, 128, 255, 255])));
    }
    let strength = if tuning.strength.is_finite() {
        tuning.strength.clamp(0.0, 8.0)
    } else {
        1.0
    };
    let k = strength * SLOPE;
    let linear = std::array::from_fn(|i| {
        let c = i as f32 / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    let mut rows: [Vec<f32>; 3] = std::array::from_fn(|_| vec![0.; w as usize]);
    luma_row(base, h - 1, &linear, &mut rows[0]);
    luma_row(base, 0, &linear, &mut rows[1]);
    let mut out = RgbaImage::new(w, h);
    for y in 0..h {
        luma_row(
            base,
            if y + 1 == h { 0 } else { y + 1 },
            &linear,
            &mut rows[2],
        );
        let [top, mid, bottom] = &rows;
        for x in 0..w as usize {
            let left = if x == 0 { w as usize - 1 } else { x - 1 };
            let right = if x + 1 == w as usize { 0 } else { x + 1 };
            let gx = (top[right] + 2. * mid[right] + bottom[right])
                - (top[left] + 2. * mid[left] + bottom[left]);
            // 贴图行号向下而 v 向上。
            let gv = (top[left] + 2. * top[x] + top[right])
                - (bottom[left] + 2. * bottom[x] + bottom[right]);
            let mut nx = -gx * k;
            let mut ny = -gv * k;
            if tuning.flip_u {
                nx = -nx;
            }
            if tuning.flip_v {
                ny = -ny;
            }
            let inv = 1.0 / (nx * nx + ny * ny + 1.0).sqrt();
            out.put_pixel(
                x as u32,
                y,
                Rgba([encode(nx * inv), encode(ny * inv), encode(inv), 255]),
            );
        }
        rows.rotate_left(1);
    }
    Arc::new(out)
}

impl Panel {
    fn settings(&self, map: &Arc<RgbaImage>) -> Option<Tuning> {
        self.generated
            .iter()
            .find_map(|(g, tuning)| std::ptr::eq(g.as_ptr(), Arc::as_ptr(map)).then_some(*tuning))
    }
    fn remember(&mut self, map: &Arc<RgbaImage>) {
        self.generated
            .retain(|(g, _)| g.strong_count() != 0 && !std::ptr::eq(g.as_ptr(), Arc::as_ptr(map)));
        self.generated.push((Arc::downgrade(map), self.tuning));
        if self.generated.len() > REMEMBER {
            self.generated.remove(0);
        }
    }
    /// 法线通道行下方的推断控件。返回 true 表示本次改写了法线贴图，需要提交 Recipe。
    /// 已有且不是我们生成的贴图（用户原有的法线）不提供覆盖入口。
    pub fn controls(
        &mut self,
        ui: &mut egui::Ui,
        base: Option<&Arc<RgbaImage>>,
        map: &mut Option<Arc<RgbaImage>>,
    ) -> bool {
        let current = map.as_ref().and_then(|m| self.settings(m));
        if map.is_some() && current.is_none() {
            return false;
        }
        let Some(base) = base else {
            if current.is_some() {
                ui.small("基础色贴图已移除，无法更新推断法线。");
            }
            return false;
        };
        let mut run = false;
        ui.push_id("normal-infer", |ui| {
            ui.horizontal_wrapped(|ui| {
                if map.is_none() {
                    if ui
                        .button("从基础色推断法线")
                        .on_hover_text(concat!(
                            "用基础色贴图的明暗起伏生成切线空间法线：与基础色同分辨率，",
                            "共用材质的平铺、偏移与旋转；边缘环绕取样可无缝平铺。",
                            "不改动基础色，可撤销，随材质一起保存。"
                        ))
                        .clicked()
                    {
                        run = true;
                    }
                } else {
                    ui.small("法线由基础色推断");
                    if ui.button("重新推断").clicked() {
                        run = true;
                    }
                }
            });
            // 点击重新推断才应用参数，避免拖动时重复分配贴图、上传或写撤销栈。
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::Slider::new(&mut self.tuning.strength, STRENGTH_RANGE)
                        .fixed_decimals(2)
                        .text("强度"),
                );
                ui.checkbox(&mut self.tuning.flip_u, "翻转 U")
                    .on_hover_text("反转左右方向的凹凸");
                ui.checkbox(&mut self.tuning.flip_v, "翻转 V")
                    .on_hover_text("反转上下方向的凹凸（绿色通道）");
            });
            if let Some(applied) = current {
                if self.tuning != applied {
                    ui.small("点击“重新推断”应用新参数");
                } else if let Some(m) = map.as_ref() {
                    ui.small(format!(
                        "已生成 {} × {} · 强度 {:.2}",
                        m.width(),
                        m.height(),
                        applied.strength
                    ));
                }
            }
        });
        if !run {
            return false;
        }
        let img = infer(base, self.tuning);
        self.remember(&img);
        *map = Some(img);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, v: u8) -> RgbaImage {
        RgbaImage::from_pixel(w, h, Rgba([v, v, v, 255]))
    }

    #[test]
    fn flat_base_gives_neutral_normal() {
        let out = infer(&solid(8, 8, 90), Tuning::default());
        assert_eq!(out.dimensions(), (8, 8));
        for p in out.pixels() {
            assert_eq!(*p, Rgba([128, 128, 255, 255]));
        }
    }

    #[test]
    fn brighter_to_the_right_tilts_towards_minus_u() {
        let mut img = RgbaImage::new(16, 4);
        for (x, _, p) in img.enumerate_pixels_mut() {
            let v = (x * 16) as u8;
            *p = Rgba([v, v, v, 255]);
        }
        let out = infer(&img, Tuning::default());
        let p = out.get_pixel(8, 2);
        assert!(p[0] < 120, "red {}", p[0]);
        assert!((p[1] as i32 - 128).abs() <= 1, "green {}", p[1]);
        assert!(p[2] > 200, "blue {}", p[2]);
    }

    #[test]
    fn brighter_downwards_tilts_towards_plus_v() {
        let mut img = RgbaImage::new(4, 16);
        for (_, y, p) in img.enumerate_pixels_mut() {
            let v = (y * 16) as u8;
            *p = Rgba([v, v, v, 255]);
        }
        let out = infer(&img, Tuning::default());
        let p = out.get_pixel(2, 8);
        assert!(p[1] > 136, "green {}", p[1]);
        assert!((p[0] as i32 - 128).abs() <= 1, "red {}", p[0]);
    }

    #[test]
    fn flips_reverse_the_tilt_around_neutral() {
        let mut img = RgbaImage::new(16, 16);
        for (x, y, p) in img.enumerate_pixels_mut() {
            let v = (x * 8 + y * 8) as u8;
            *p = Rgba([v, v, v, 255]);
        }
        let plain = infer(&img, Tuning::default());
        let u = infer(
            &img,
            Tuning {
                flip_u: true,
                ..Tuning::default()
            },
        );
        let v = infer(
            &img,
            Tuning {
                flip_v: true,
                ..Tuning::default()
            },
        );
        let p = plain.get_pixel(8, 8);
        let pu = u.get_pixel(8, 8);
        let pv = v.get_pixel(8, 8);
        assert!((p[0] as i32 - 128).abs() > 4 && (p[1] as i32 - 128).abs() > 4);
        assert!(((p[0] as i32 + pu[0] as i32) - 255).abs() <= 1);
        assert_eq!(pu[1], p[1]);
        assert!(((p[1] as i32 + pv[1] as i32) - 255).abs() <= 1);
        assert_eq!(pv[0], p[0]);
    }

    #[test]
    fn strength_scales_the_tilt_and_zero_is_neutral() {
        let mut img = RgbaImage::new(16, 4);
        for (x, _, p) in img.enumerate_pixels_mut() {
            let v = (x * 16) as u8;
            *p = Rgba([v, v, v, 255]);
        }
        let weak = infer(
            &img,
            Tuning {
                strength: 0.25,
                ..Tuning::default()
            },
        );
        let strong = infer(
            &img,
            Tuning {
                strength: 2.0,
                ..Tuning::default()
            },
        );
        let off = infer(
            &img,
            Tuning {
                strength: 0.0,
                ..Tuning::default()
            },
        );
        assert!(128 - weak.get_pixel(8, 2)[0] as i32 > 0);
        assert!(128 - strong.get_pixel(8, 2)[0] as i32 > 128 - weak.get_pixel(8, 2)[0] as i32);
        assert_eq!(*off.get_pixel(8, 2), Rgba([128, 128, 255, 255]));
    }

    #[test]
    fn edges_wrap_for_seamless_tiling() {
        // 只有第 0 列亮：环绕取样下第 0 列的左右邻居都是第 7 列与第 1 列（都暗），
        // 所以第 0 列保持中性；若按夹取取样，它会看到自己是亮值而出现接缝。
        let mut img = RgbaImage::new(8, 4);
        for y in 0..4 {
            img.put_pixel(0, y, Rgba([255, 255, 255, 255]));
            for x in 1..8 {
                img.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        let out = infer(&img, Tuning::default());
        assert_eq!(*out.get_pixel(0, 2), Rgba([128, 128, 255, 255]));
        assert!(out.get_pixel(1, 2)[0] > 128);
        // 上下边缘同样环绕：整行相同亮度时绿色通道保持中性。
        assert!((out.get_pixel(0, 0)[1] as i32 - 128).abs() <= 1);
    }

    #[test]
    fn deterministic_and_input_untouched() {
        let mut img = RgbaImage::new(9, 7);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = Rgba([
                (x * 23) as u8,
                (y * 31) as u8,
                ((x + y) * 13) as u8,
                (x * 7) as u8,
            ]);
        }
        let before = img.as_raw().clone();
        let tuning = Tuning {
            strength: 1.5,
            flip_u: true,
            flip_v: false,
        };
        let a = infer(&img, tuning);
        let b = infer(&img, tuning);
        assert_eq!(a.as_raw(), b.as_raw());
        assert_eq!(img.as_raw(), &before);
        assert!(a.pixels().all(|p| p[3] == 255));
        assert!(a.pixels().all(|p| p[2] >= 128));
    }

    #[test]
    fn empty_base_still_yields_a_neutral_pixel() {
        let out = infer(&RgbaImage::new(0, 0), Tuning::default());
        assert_eq!(out.dimensions(), (1, 1));
        assert_eq!(*out.get_pixel(0, 0), Rgba([128, 128, 255, 255]));
    }

    #[test]
    fn panel_only_recognises_its_own_maps() {
        let mut panel = Panel::default();
        let base = Arc::new(solid(4, 4, 128));
        let generated = infer(&base, panel.tuning);
        let other = Arc::new(solid(4, 4, 0));
        assert_eq!(panel.settings(&other), None);
        panel.remember(&generated);
        assert_eq!(Arc::strong_count(&generated), 1);
        assert_eq!(panel.settings(&generated), Some(panel.tuning));
        assert_eq!(panel.settings(&other), None);
        let lookalike = Arc::new((*generated).clone());
        assert_eq!(panel.settings(&lookalike), None);
        assert_eq!(panel.tuning, Tuning::default());
    }
}
