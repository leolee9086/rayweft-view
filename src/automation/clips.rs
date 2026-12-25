//! 只定义 MCP 参数与回执；读写由拥有该文档的线程执行。
use super::{SHARED, documents::EntityAccess};
use anyhow::{Context as _, Result};
use cordis::Context;
use cordis_commands::{Commands, Output};
use rayweft_view::transforms::{
    clip_edit::{Edit, Targets, fit_bound, fit_branch, fit_scene},
    clips::clip,
    operation::Target,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Create {
    document: u64,
    name: String,
    /// 取尺寸的实体或组合句柄，不修改作用名单。
    fit_to: Option<String>,
    /// 用给定分支的网格取尺寸并仅裁这些实例；不能另传位置、配置或 fit_to。
    fit_and_bind: Option<Vec<String>>,
    position: Option<[f32; 3]>,
    config: Option<Edit>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Query {
    document: u64,
    entity: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Configure {
    document: u64,
    entity: String,
    edit: Edit,
}

pub(super) fn register<D: EntityAccess>(
    ctx: &Context,
    bus: &Arc<Commands>,
    host: &D,
) -> Result<()> {
    let docs = host.clone();
    bus.register(
        ctx, "clip_create",
        "创建独立裁剪根节点，返回 entity。fit_to 可用模型或组合句柄取范围，不改变过滤；显式位置和边界优先。fit_and_bind 单独传非空句柄数组：按这些分支建框并只裁其中网格。不指定 fit_to 且省略 position 和 config 时包住当前场景。position 世界位置（米），默认原点。config 默认启用、全场、六面关闭。lower/upper 各为局部 XYZ 米数，null 关闭该面。filter.include 缺省或 null 为全部，[] 为空，exclude 优先。",
        SHARED, move |q: Create| {
            let docs = docs.clone();
            async move {
                let op = match (q.fit_and_bind, q.fit_to, q.config, q.position) {
                    (Some(ids), None, None, None) => fit_bound(q.name, ids.into_iter().map(Target::Handle).collect()),
                    (Some(_), ..) => anyhow::bail!("fit_and_bind 不能同时指定 fit_to、position 或 config"),
                    (None, Some(id), config, position) => fit_branch(q.name,Target::Handle(id),config.unwrap_or_default(),position),
                    (None, None, None, None) => fit_scene(q.name),
                    (None, None, config, position) => config.unwrap_or_default().create(q.name, position.unwrap_or_default()),
                };
                docs.submit(q.document, op).await
            }
        },
    )?;
    let docs = host.clone();
    bus.register(
        ctx,
        "clip_get",
        "读取裁剪框的开关、局部六面与冻结的实例句柄。位姿由 transform_list 提供。",
        SHARED,
        move |Query { document, entity }| {
            let docs = docs.clone();
            async move {
                docs.read(document, entity, move |w, id| {
                    let config = clip(w, id).context("请选择裁剪框")?;
                    let (lower, upper) = config.shape.bounds();
                    Ok(Output::Json(json!({
                        "document": document, "entity": id.to_bits().to_string(),
                        "enabled": config.enabled, "lower": lower, "upper": upper,
                        "filter": Targets::snapshot(&config.filter),
                    })))
                })
                .await
            }
        },
    )?;
    let docs = host.clone();
    bus.register(
        ctx, "clip_edit",
        "一次撤销。edit 只改给出的 enabled、lower、upper、filter；每侧按局部 XYZ 米整体写入，元素 null 关闭该面。filter 整组替换，include 缺省或 null 为全部，[] 为空，exclude 优先。",
        SHARED, move |q: Configure| {
            let docs = docs.clone();
            async move { docs.submit(q.document, q.edit.on(Target::Handle(q.entity))).await }
        },
    )
}

#[cfg(test)]
#[path = "../../tests/unit/automation/clips.rs"]
mod tests;
