//! 灯光命令只定义协议和实体操作；窗口与渲染后端由宿主负责。
use super::{SHARED, documents::EntityAccess};
use anyhow::{Context as _, Result};
use cordis::Context;
use cordis_commands::{Commands, Output};
use rayweft_view::transforms::{
    lights::{Edit, Snapshot},
    operation::Target,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Query {
    document: u64,
    entity: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Change {
    document: u64,
    entity: String,
    edit: Edit,
}

#[derive(Serialize)]
struct Reply {
    document: u64,
    entity: String,
    #[serde(flatten)]
    lamp: Snapshot,
}

pub(super) fn register<D: EntityAccess>(
    ctx: &Context,
    bus: &Arc<Commands>,
    host: &D,
) -> Result<()> {
    let documents = host.clone();
    bus.register(
        ctx,
        "light_get",
        "查询灯种、强度单位、色温和有效线性光色。返回当前及初始参数。",
        SHARED,
        move |Query { document, entity }| {
            let documents = documents.clone();
            async move {
                let lamp = documents
                    .read(document, entity.clone(), |w, id| {
                        Snapshot::read(w, id).context("请选择灯光实体")
                    })
                    .await?;
                Ok(Output::Json(serde_json::to_value(Reply {
                    document,
                    entity,
                    lamp,
                })?))
            }
        },
    )?;
    let documents = host.clone();
    bus.register(
        ctx,
        "light_edit",
        "set 修改指定属性（kelvin 与线性 color 互斥）；exposure 按 stops 调整灯光强度（+1 加倍，-1 减半）；reset 恢复导入值。支持撤销。",
        SHARED,
        move |q: Change| {
            let documents = documents.clone();
            async move {
                documents.submit(q.document, q.edit.on(Target::Handle(q.entity))).await
            }
        },
    )
}

#[cfg(test)]
#[path = "../../tests/unit/automation/lights.rs"]
mod tests;
