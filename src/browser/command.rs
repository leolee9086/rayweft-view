//! 窗口和无窗 MCP 共用相同的输入，宿主只决定在哪条线程上交付结果。
use super::{Browser, LEVELS, PAGE_SIZE};
use anyhow::{Context as _, Result, ensure};
use cordis::Context;
use cordis_commands::{Commands, Output, Source};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Browse {
    /// 名称、编号或英文标签。修改时回到第一页，空串清空过滤。
    query: Option<String>,
    /// 从 1 开始，每页四项。首次加载完成后才能跳到后续页。
    page: Option<usize>,
    /// 显式从网络更新。默认优先已加载目录或本地缓存。
    #[serde(default)]
    refresh: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Apply {
    /// 当前目录中的完整资源编号，不接受路径或网址。
    id: String,
    /// 1k / 2k / 4k / 8k。
    resolution: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Status {
    /// 查询指定天球请求的回执。省略时显示最近一次。
    request: Option<u64>,
}
pub(crate) enum Action {
    Browse(Browse),
    Apply(Apply),
    Status(Status),
}

pub(crate) fn register<F, Fut>(ctx: &Context, bus: &Arc<Commands>, submit: F) -> Result<()>
where
    F: Fn(Action) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Output>> + Send + 'static,
{
    let sources = &[Source::Local, Source::Automation];
    let browse = submit.clone();
    bus.register(
        ctx,
        "sky_catalog",
        "浏览或更新 Poly Haven 目录；每页四项。首次异步读取，后续用 sky_status 查询，不下载天球。",
        sources,
        move |p: Browse| browse(Action::Browse(p)),
    )?;
    let apply = submit.clone();
    bus.register(ctx, "sky_apply", "应用目录内指定编号和分辨率的天球；返回 receipt.request，用 sky_status 查结果。无窗只更改后续渲染。", sources, move |p: Apply| apply(Action::Apply(p)))?;
    bus.register(ctx, "sky_status", "只读当前页、应用回执与当前天球编号，不联网。configured 表示已配置，applied 表示窗口光追已提交。", sources, move |p: Status| submit(Action::Status(p)))?;
    Ok(())
}

impl Browser {
    pub(crate) fn command(&mut self, action: Action) -> Result<Output> {
        let receipt = match action {
            Action::Browse(Browse {
                query,
                page,
                refresh,
            }) => {
                // 在修改浏览位置之前校验目标页，拒绝时保留上一次有效选择。
                let query = query.unwrap_or_else(|| self.query.clone());
                let changed = query != self.query;
                let target = page.unwrap_or(if changed { 1 } else { self.page + 1 });
                if refresh {
                    ensure!(self.list_request.is_none(), "目录仍在加载，稍后再更新");
                }
                if target != 1 {
                    let total = self.filtered(&query).count();
                    ensure!(
                        target > 0 && target <= total.div_ceil(PAGE_SIZE),
                        "页码超出当前目录范围"
                    );
                }
                if changed || self.page + 1 != target {
                    self.query = query;
                    self.change_page(target - 1);
                }
                if refresh || self.entries.is_empty() {
                    self.list(refresh);
                }
                self.history.back()
            }
            Action::Apply(Apply { id, resolution }) => {
                let quality = LEVELS
                    .iter()
                    .position(|v| v.eq_ignore_ascii_case(&resolution))
                    .context("不支持的天球分辨率")?;
                ensure!(
                    self.entries.iter().any(|e| e.id == id),
                    "请先加载目录并选择有效的天球编号"
                );
                self.apply(&id, LEVELS[quality])?;
                self.quality = quality;
                self.history.back()
            }
            Action::Status(Status { request: Some(id) }) => Some(
                self.history
                    .iter()
                    .find(|r| r.request == id)
                    .context("天球请求不存在或回执已过期")?,
            ),
            Action::Status(Status { request: None }) => self.history.back(),
        };
        let (total, entries) = self.matches();
        let items: Vec<_> = entries
            .iter()
            .map(|e| json!({"id": e.id, "name": e.name}))
            .collect();
        let state = if self.list_request.is_some() {
            "loading"
        } else if self.list_error.is_some() {
            "failed"
        } else if self.entries.is_empty() {
            "idle"
        } else {
            "ready"
        };
        Ok(Output::Json(json!({
            "catalog": state, "catalog_error": self.list_error, "query": self.query,
            "page": self.page + 1, "pages": total.div_ceil(PAGE_SIZE).max(1), "total": total, "items": items,
            "resolution": LEVELS[self.quality], "can_apply": self.can_apply() && !self.entries.is_empty(),
            "receipt": receipt, "current": self.current,
        })))
    }
}
