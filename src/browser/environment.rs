//! 窗口与无窗共用协议。只接受参数，不允许脚本把任意本地路径伪装成环境。
use super::Phase;
use anyhow::{Context as _, Result, ensure};
use cordis::Context;
use cordis_commands::{Commands, Output};
use rayweft_view::environment::Lighting;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Query {
    /// 可传预期窗口文档号，无窗口时省略。
    document: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Change {
    /// 窗口必填，取自 environment_get；无窗口会话绑定单一输入，省略此项。
    document: Option<u64>,
    edit: Edit,
}

#[derive(Deserialize, JsonSchema, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    /// 保留贴图，独立使用；恢复打开该天球时的默认参数。
    #[serde(default)]
    reset: bool,
    /// 天球方位角（度）。
    yaw: Option<f32>,
    /// 照明亮度（档）。
    ev: Option<f32>,
    /// 仅影响相机看到的背景（档）。
    background_ev: Option<f32>,
    visible: Option<bool>,
    /// 0 关闭环境主灯。
    key: Option<f32>,
    azimuth: Option<f32>,
    elevation: Option<f32>,
    diameter: Option<f32>,
    linked: Option<bool>,
    /// 太阳色温（K）：给数字即开启并设为该值，null 恢复旧版原色（None），省略则不变。
    #[serde(default, deserialize_with = "nullable")]
    sun_kelvin: Option<Option<f32>>,
    /// 环境色温（K）：给数字即开启并设为该值，null 恢复旧版原色（None），省略则不变。
    #[serde(default, deserialize_with = "nullable")]
    environment_kelvin: Option<Option<f32>>,
}

/// `Option<Option<f32>>` 默认把 JSON null 和缺字段都读成外层 None，分不出「恢复原色」和「不改」。
/// 走 `Option::<f32>::deserialize` 再包一层：null → Some(None)，数字 → Some(Some(k))，缺字段仍走 default 的 None。
fn nullable<'de, D>(d: D) -> std::result::Result<Option<Option<f32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<f32>::deserialize(d).map(Some)
}

impl Edit {
    pub(crate) fn apply(mut self, current: Option<&Lighting>) -> Result<Lighting> {
        let current = current.context("请先选择 HDR 或 EXR 天球")?;
        let reset = std::mem::take(&mut self.reset);
        ensure!(
            reset == (self == Self::default()),
            "请指定环境参数，或单独使用 reset"
        );
        if reset {
            return Ok(current.reset());
        }
        let next = Lighting {
            map: current.map.clone(),
            yaw: self.yaw.unwrap_or(current.yaw),
            ev: self.ev.unwrap_or(current.ev),
            background_ev: self.background_ev.unwrap_or(current.background_ev),
            visible: self.visible.unwrap_or(current.visible),
            key: self.key.unwrap_or(current.key),
            azimuth: self.azimuth.unwrap_or(current.azimuth),
            elevation: self.elevation.unwrap_or(current.elevation),
            diameter: self.diameter.unwrap_or(current.diameter),
            linked: self.linked.unwrap_or(current.linked),
            sun_kelvin: self.sun_kelvin.unwrap_or(current.sun_kelvin),
            environment_kelvin: self
                .environment_kelvin
                .unwrap_or(current.environment_kelvin),
        };
        next.validate()?;
        Ok(next)
    }
}

pub(crate) fn reply(document: Option<u64>, sky: Option<&Lighting>, state: Option<Phase>) -> Output {
    Output::Json(json!({"document": document, "environment": sky, "state": state}))
}

pub(crate) fn register<F, Fut>(ctx: &Context, bus: &Arc<Commands>, submit: F) -> Result<()>
where
    F: Fn(Option<u64>, Option<Edit>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Output>> + Send + 'static,
{
    let query = submit.clone();
    bus.register(ctx, "environment_get", "查询当前文档号、已提交的 HDR 名称、尺寸、光照、背景和环境主灯。无天球时 environment 为空。", move |q: Query| query(q.document, None))?;
    bus.register(ctx, "environment_edit", "按 edit 修改已选天球参数或单独 reset。窗口需 document，无窗口省略。sun_kelvin / environment_kelvin 传数字（1000–15000 K）即开启，传 null 恢复旧版原色，省略则不变；环境 6500 K 无偏色。成功后用于后续整场另存和出图，不改原文件。", move |q: Change| submit(q.document, Some(q.edit)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(json: &str) -> Result<Edit> {
        Ok(serde_json::from_str(json)?)
    }

    /// 真实 JSON：数字=开启，省略=不动，null=恢复旧版原色；两种 null 写法都要能单独生效。
    #[test]
    fn kelvin_json_distinguishes_set_untouched_and_cleared() -> Result<()> {
        let current = Lighting::studio();
        assert_eq!(
            (current.sun_kelvin, current.environment_kelvin),
            (None, None)
        );
        // 给数字：各自开启。
        let next =
            edit(r#"{"sun_kelvin": 5500, "environment_kelvin": 6500}"#)?.apply(Some(&current))?;
        assert_eq!(
            (next.sun_kelvin, next.environment_kelvin),
            (Some(5500.), Some(6500.))
        );
        // 省略色温：只改给出的参数，色温保持不动。
        let next = edit(r#"{"yaw": 90}"#)?.apply(Some(&next))?;
        assert_eq!(next.yaw, 90.);
        assert_eq!(
            (next.sun_kelvin, next.environment_kelvin),
            (Some(5500.), Some(6500.))
        );
        // 单项 null：只把这一项恢复原色，另一项不动。
        let next = edit(r#"{"sun_kelvin": null}"#)?.apply(Some(&next))?;
        assert_eq!(
            (next.sun_kelvin, next.environment_kelvin),
            (None, Some(6500.))
        );
        let next = edit(r#"{"environment_kelvin": null}"#)?.apply(Some(&next))?;
        assert_eq!((next.sun_kelvin, next.environment_kelvin), (None, None));
        // 越界由 validate 拒绝，不静默夹取。
        assert!(
            edit(r#"{"sun_kelvin": 999}"#)?
                .apply(Some(&current))
                .is_err()
        );
        assert!(
            edit(r#"{"environment_kelvin": 15001}"#)?
                .apply(Some(&current))
                .is_err()
        );
        Ok(())
    }

    /// 命令入参的真实形状 {"document": n, "edit": {...}}，以及 reset 仍整项回到原色。
    #[test]
    fn kelvin_json_matches_the_command_wrapper_and_reset_clears_both() -> Result<()> {
        let change: Change =
            serde_json::from_str(r#"{"document": 7, "edit": {"sun_kelvin": 3000}}"#)?;
        assert_eq!(change.document, Some(7));
        let current = Lighting::studio();
        let next = change.edit.apply(Some(&current))?;
        assert_eq!(
            (next.sun_kelvin, next.environment_kelvin),
            (Some(3000.), None)
        );
        let reset = edit(r#"{"reset": true}"#)?.apply(Some(&next))?;
        assert_eq!((reset.sun_kelvin, reset.environment_kelvin), (None, None));
        // reset 与参数同给仍是错误，不会被当成参数或 reset 悄悄接受。
        assert!(
            edit(r#"{"reset": true, "sun_kelvin": 5500}"#)?
                .apply(Some(&current))
                .is_err()
        );
        Ok(())
    }
}
