//! 非 Windows 平台桩：本机 AI 协作首版只支持 Windows，功能明确不可用，不静默降级。

use std::sync::Arc;

use anyhow::{Result, anyhow};
use cordis_commands::Commands;

/// 非 Windows 上不会监听任何传输。
pub(crate) struct Host;

/// 与 Windows 版本同形的状态快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) instance: String,
    pub(crate) short: String,
    pub(crate) enabled: bool,
    pub(crate) session: Option<u64>,
    pub(crate) document: Option<String>,
    pub(crate) last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Attached { session: u64 },
    Detached { session: u64 },
    Error(String),
}

impl Host {
    pub(crate) fn new(
        _handle: tokio::runtime::Handle,
        _wake: Arc<dyn Fn() + Send + Sync>,
        _session: crate::collaboration::Session,
    ) -> Self {
        Self
    }

    pub(crate) fn status(&self) -> Status {
        Status {
            instance: String::new(),
            short: String::new(),
            enabled: false,
            session: None,
            document: None,
            last_error: Some("本机 AI 协作仅支持 Windows 10 及以上版本。".into()),
        }
    }

    pub(crate) fn set_document(&mut self, _title: Option<&str>) {}

    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        Vec::new()
    }

    pub(crate) fn enable(&mut self, _commands: Arc<Commands>) -> Result<()> {
        Err(anyhow!("本机 AI 协作仅支持 Windows 10 及以上版本。"))
    }

    pub(crate) fn disable(&mut self) {}

    pub(crate) fn disconnect(&mut self) {}
}
