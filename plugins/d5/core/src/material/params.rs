//! D5 材质参数表：`matInfo` / `matInfo2` 里的 `{name, type, value}` 三元组。
//!
//! 真实素材里参数名的大小写和尾随空格并不统一（`Light`/`light`、`Opacity`/`Opacity `），
//! 所以查找先精确、再按去空白小写比较。标量写成 `X=.. Y=.. Z=..`（Y/Z 是控件范围），
//! 颜色写成 `(R=..,G=..,B=..,A=..)`，贴图（`type == 3`）写成包内相对路径。

use anyhow::{Result, bail};

pub(super) struct Params {
    list: Vec<Param>,
}

struct Param {
    name: String,
    kind: f64,
    value: String,
}

impl Params {
    /// `value` 可以是装着数组的 JSON 字符串（D5A 与多数 D5M），也可以直接是数组（部分制式模板）。
    /// 缺省或空串表示没有这一组参数；写坏了的 JSON 或不认识的形状返回错误，由调用方决定是失败还是告警。
    pub(super) fn parse(
        value: Option<&serde_json::Value>,
        material: &str,
        label: &str,
    ) -> Result<Self> {
        let parsed;
        let array = match value {
            None | Some(serde_json::Value::Null) => return Ok(Self::empty()),
            Some(serde_json::Value::String(text)) => {
                if text.trim().is_empty() {
                    return Ok(Self::empty());
                }
                match serde_json::from_str::<serde_json::Value>(text) {
                    Ok(value) => {
                        parsed = value;
                        &parsed
                    }
                    Err(error) => {
                        bail!("材质「{material}」的 {label} 不是合法 JSON：{error}")
                    }
                }
            }
            Some(other) => other,
        };
        let Some(items) = array.as_array() else {
            bail!("材质「{material}」的 {label} 不是参数数组");
        };
        Ok(Self {
            list: items.iter().filter_map(Param::parse).collect(),
        })
    }

    pub(super) fn empty() -> Self {
        Self { list: Vec::new() }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub(super) fn has(&self, names: &[&str]) -> bool {
        self.find(names).is_some()
    }

    /// 有没有某个前缀的参数（D5 的次表面散射一组都叫 `SSS*`）。
    pub(super) fn has_prefix(&self, prefix: &str) -> bool {
        let prefix = prefix.to_lowercase();
        self.list
            .iter()
            .any(|p| p.name.trim().to_lowercase().starts_with(&prefix))
    }

    fn find(&self, names: &[&str]) -> Option<&Param> {
        for name in names {
            if let Some(found) = self.list.iter().find(|p| p.name == *name) {
                return Some(found);
            }
        }
        for name in names {
            let key = name.trim().to_lowercase();
            if let Some(found) = self
                .list
                .iter()
                .find(|p| p.name.trim().to_lowercase() == key)
            {
                return Some(found);
            }
        }
        None
    }

    /// 标量取 `X=`（Y/Z 是控件范围，不是值）。
    pub(super) fn scalar(&self, names: &[&str]) -> Option<f32> {
        let value = number(&self.find(names)?.value, 'X')?;
        value.is_finite().then_some(value)
    }

    /// `type == 3` 的贴图槽；空串表示这个槽没设贴图。
    pub(super) fn texture(&self, names: &[&str]) -> Option<&str> {
        let param = self.find(names)?;
        if param.kind != 3. {
            return None;
        }
        let value = param.value.trim();
        (!value.is_empty()).then_some(value)
    }

    pub(super) fn color(&self, names: &[&str]) -> Option<[f32; 4]> {
        let value = &self.find(names)?.value;
        let r = number(value, 'R')?;
        let g = number(value, 'G')?;
        let b = number(value, 'B')?;
        let a = number(value, 'A').unwrap_or(1.);
        [r, g, b, a]
            .iter()
            .all(|v| v.is_finite())
            .then_some([r, g, b, a])
    }

    /// D5 的开关都是 0/1 标量。
    pub(super) fn flag(&self, names: &[&str]) -> Option<bool> {
        self.scalar(names).map(|v| v > 0.5)
    }
}

impl Param {
    fn parse(value: &serde_json::Value) -> Option<Self> {
        let object = value.as_object()?;
        let name = object.get("name")?.as_str()?.trim().to_owned();
        if name.is_empty() {
            return None;
        }
        let kind = object.get("type").and_then(|v| v.as_f64()).unwrap_or(0.);
        let value = match object.get("value") {
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(serde_json::Value::Number(number)) => number.to_string(),
            _ => String::new(),
        };
        Some(Self { name, kind, value })
    }
}

/// 从 `X=.. Y=..` 或 `(R=..,G=..,...)` 里取一个分量；`=` 前必须是分隔符，避免把别的单词当成键。
fn number(text: &str, key: char) -> Option<f32> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for (at, _) in lower.match_indices(key.to_ascii_lowercase()) {
        if at > 0 && bytes[at - 1].is_ascii_alphabetic() {
            continue;
        }
        let rest = lower[at + 1..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let token: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e' | 'E'))
            .collect();
        for end in (1..=token.len()).rev() {
            if let Ok(value) = token[..end].parse::<f32>() {
                return Some(value);
            }
        }
    }
    None
}
