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
            return Ok(Lighting::new(current.map.clone()));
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
    bus.register(ctx, "environment_edit", "按 edit 修改已选天球参数或单独 reset。窗口需 document，无窗口省略。成功后用于后续整场另存和出图，不改原文件。", move |q: Change| submit(q.document, Some(q.edit)))
}
