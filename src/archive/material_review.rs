//! 原配方、MaterialX 与 USD 预览不是同一个数值域。仅对确实不能编码的目标字段提出改写。
use super::{Export, Recipe, Settings};
use anyhow::Result;
use rayweft_output::Target;

#[derive(Default)]
pub struct MaterialReview {
    fields: Vec<String>,
    preview: Vec<String>,
}

impl MaterialReview {
    /// MTLX 单独写颜色和强度，不需要 USD 预览乘积。
    pub fn changes(&self, path: &std::path::Path) -> impl Iterator<Item = &str> {
        let usd = !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mtlx"));
        self.fields
            .iter()
            .chain(self.preview.iter().filter(move |_| usd))
            .map(String::as_str)
    }
}

/// 在系统保存窗口确认后提交的只能是同一份冻结副本。
pub struct ReviewedExport(Export);
impl ReviewedExport {
    pub fn publish(self, target: &Target) -> Result<()> {
        self.0.encode(target)
    }
}

impl Export {
    /// 只有交互入口能把这份建议交给本人确认；无窗口入口不默认接受改写。
    pub fn review_materials(mut self) -> (ReviewedExport, MaterialReview) {
        let mut review = MaterialReview::default();
        for (id, name, r) in &mut self.contents.items {
            review.inspect(*id, name, r);
        }
        (ReviewedExport(self), review)
    }

    pub(super) fn require_lossless(&self, target: &Target) -> Result<()> {
        let mut review = MaterialReview::default();
        for (id, name, r) in &self.contents.items {
            review.inspect(*id, name, &mut r.clone());
            if let Some(change) = review.changes(target.path()).next() {
                anyhow::bail!("{change}；需要在图形界面确认改写，未写入目标");
            }
        }
        Ok(())
    }
}

impl MaterialReview {
    fn inspect(&mut self, id: usize, name: &str, r: &mut Recipe) {
        crate::materials::non_finite(&mut r.settings, |field, value, fallback| {
            self.fields
                .push(format!("{name} (#{id}) · {field}: {value} → {fallback}"));
            *value = fallback;
        });
        Preview::new(
            &r.settings,
            r.maps.each_ref().map(Option::is_some),
            |field, value, bound| {
                self.preview.push(format!(
                    "{name} (#{id}) · USD 预览 {field}: {value:e} → {bound:e}"
                ));
            },
        );
    }
}

/// 预览中只有这些派生量涉及溢出。用更宽的中间值区分真正的溢出和中间运算抵消。
pub(super) struct Preview {
    pub translation: [f32; 2],
    pub normal: f32,
    pub emission: [f32; 3],
    pub opacity: f32,
}
impl Preview {
    pub(super) fn new(
        s: &Settings,
        maps: [bool; 8],
        mut report: impl FnMut(&str, f64, f32),
    ) -> Self {
        let mut float = |field: &str, v: f64| {
            let encoded = v as f32;
            if encoded.is_finite() {
                return encoded;
            }
            let bound = f32::MAX.copysign(encoded);
            report(field, v, bound);
            bound
        };
        let mut translation = [0.; 2];
        if maps.contains(&true) {
            let (sin, cos) = f64::from(s.degrees).to_radians().sin_cos();
            let sy = f64::from(s.repeat[1]);
            translation = [
                float("translation[0]", f64::from(s.offset[0]) - sin * sy),
                float("translation[1]", 1. - f64::from(s.offset[1]) - cos * sy),
            ];
        }
        let normal = if maps[1] {
            float("normal.scale", 2. * f64::from(s.normal))
        } else {
            0.
        };
        let emission = std::array::from_fn(|i| {
            float(
                ["emissiveColor.r", "emissiveColor.g", "emissiveColor.b"][i],
                f64::from(s.emission[i]) * f64::from(s.intensity),
            )
        });
        let opacity = if maps[0] && s.cutoff != 0. {
            0.
        } else {
            float(
                "opacity",
                f64::from(s.base[3]) * (1. - f64::from(s.transmission) * 0.9),
            )
        };
        Self {
            translation,
            normal,
            emission,
            opacity,
        }
    }
}
