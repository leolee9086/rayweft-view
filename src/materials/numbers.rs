//! 材质的建议区间只属于控件。数据边界只处理不能在目标格式中表示的数。
use super::{Result, Settings};

/// 编辑、读回与导出共用字段清单；对外传入的配方从不原地更正。
pub(crate) fn non_finite(s: &mut Settings, mut visit: impl FnMut(&str, &mut f32, f32)) {
    let d = Settings::default();
    macro_rules! values {
        ($($key:ident),*) => { $(if !s.$key.is_finite() { visit(stringify!($key), &mut s.$key, d.$key); })* };
    }
    values!(
        metal,
        rough,
        spec,
        normal,
        ao,
        intensity,
        transmission,
        ior,
        cutoff,
        coat,
        coat_rough,
        degrees
    );
    for (name, values, defaults) in [
        ("base", s.base.as_mut_slice(), d.base.as_slice()),
        ("emission", &mut s.emission, &d.emission),
        ("repeat", &mut s.repeat, &d.repeat),
        ("offset", &mut s.offset, &d.offset),
    ] {
        for (i, (v, &default)) in values.iter_mut().zip(defaults).enumerate() {
            if !v.is_finite() {
                visit(&format!("{name}[{i}]"), v, default);
            }
        }
    }
}

pub fn validate(s: &Settings) -> Result<()> {
    let mut error = None;
    non_finite(&mut s.clone(), |key, v, _| {
        if error.is_none() {
            error = Some(anyhow::anyhow!("材质 {key} = {v} 不是有限数值"));
        }
    });
    error.map_or(Ok(()), Err)
}
