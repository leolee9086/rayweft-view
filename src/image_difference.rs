//! RGB 数值差异共用同一口径。调用方按实际空间归属划分内缝，不能用名义块宽替代。
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(crate) const RADIUS: u32 = 4;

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
            ensure!(error.is_finite(), "图像包含非有限通道值");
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

#[derive(Default)]
pub(crate) struct Difference {
    seams: Errors,
    interior: Errors,
}

impl Difference {
    pub(crate) fn add(&mut self, seam: bool, a: [f64; 3], b: [f64; 3]) -> Result<()> {
        let region = if seam {
            &mut self.seams
        } else {
            &mut self.interior
        };
        region.add(a, b)
    }

    pub(crate) fn report(&self) -> Value {
        self.summary("full")
    }

    // 抽样不能借用全图字段，否则下游会把样本相等解释为整幅相等。
    pub(crate) fn sample_report(&self) -> Value {
        self.summary("sampled")
    }

    fn summary(&self, total: &str) -> Value {
        json!({
            "seam_radius": RADIUS, (total): self.seams.combined(&self.interior).report(),
            "seams": self.seams.report(), "interior": self.interior.report(),
        })
    }
}
