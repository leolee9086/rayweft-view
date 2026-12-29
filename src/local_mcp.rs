//! 普通窗口可选启用的本机 AI 协作传输（计划批次 2A）。
//!
//! - 只有显式开启“允许本机 AI 协作”的普通窗口才创建仅当前登录用户可访问的本机命名管道；
//!   不监听任何网络地址，管道拒绝远程客户端，握手前不暴露 MCP。
//! - `--mcp-list` 列出经握手确认的存活实例（JSON），`--mcp-attach <实例标识>` 把 stdio
//!   桥接到指定窗口；实例标识包含每次启动生成的代次，目标必须明确，绝不按前台焦点猜。
//! - 桥接断开只结束该连接：窗口不退出、不重载，人仍可继续编辑与保存。
//! - 目标窗口用独立的协作安全命令总线经 `cordis_mcp::serve` 托管 MCP 会话。

// 显式子模块路径：模块根文件被隔离测试宿主以 #[path] 引入时，子模块仍相对 src/ 解析。
#[cfg(windows)]
#[path = "local_mcp/client.rs"]
mod client;
#[cfg(windows)]
#[path = "local_mcp/host.rs"]
mod host;
#[cfg(windows)]
#[path = "local_mcp/identity.rs"]
mod identity;
#[cfg(windows)]
#[path = "local_mcp/protocol.rs"]
mod protocol;
#[cfg(windows)]
#[path = "local_mcp/registry.rs"]
mod registry;
#[cfg(windows)]
#[path = "local_mcp/server.rs"]
mod server;
#[cfg(windows)]
#[path = "local_mcp/win.rs"]
mod win;

#[cfg(windows)]
pub(crate) use host::{Host, Status};
#[cfg(windows)]
pub(crate) use server::Event;

#[cfg(not(windows))]
#[path = "local_mcp/unsupported.rs"]
mod unsupported;
#[cfg(not(windows))]
pub(crate) use unsupported::{Event, Host, Status};

use anyhow::{Result, anyhow};

#[cfg(windows)]
fn write_stdout(text: &str) -> Result<()> {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

/// 把存活实例转成 `--mcp-list` 的 JSON 行：instance、short、document、attached。
#[cfg(windows)]
fn list_rows(live: Vec<client::Live>) -> Vec<serde_json::Value> {
    live.into_iter()
        .map(|item| {
            serde_json::json!({
                "instance": item.entry.instance,
                "short": identity::short_code(&item.entry.instance).unwrap_or_default(),
                "document": item.document,
                "attached": item.attached,
            })
        })
        .collect()
}

/// `--mcp-list`：输出可解析的 JSON 数组，元素含 instance、short、document、attached。
/// 只列经管道握手确认的存活实例；没有实例时输出空数组。
pub(crate) fn cli_list() -> Result<()> {
    #[cfg(windows)]
    {
        let registry = registry::Registry::user().map_err(|e| anyhow!(e))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let live = runtime.block_on(client::list_live(&registry));
        write_stdout(&serde_json::to_string(&list_rows(live))?)
    }
    #[cfg(not(windows))]
    {
        Err(anyhow!("本机 AI 协作仅支持 Windows 10 及以上版本。"))
    }
}

/// `--mcp-attach <实例标识>`：把当前进程的 stdio 桥接到指定窗口的本机协作会话。
/// 只接受 `--mcp-list` 的完整实例标识或唯一 6 位短码，拒绝任何管道路径、主机名或 URL。
pub(crate) fn cli_attach(instance: &str) -> Result<()> {
    #[cfg(windows)]
    {
        identity::validate_selector(instance).map_err(|e| anyhow!(e))?;
        let registry = registry::Registry::user().map_err(|e| anyhow!(e))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = runtime.block_on(async {
            let entry = client::resolve(&registry, instance)?;
            let pipe = client::open(&entry).await?;
            client::bridge(pipe, tokio::io::stdin(), tokio::io::stdout()).await
        });
        // Windows 上标准输入的阻塞读线程无法强制中止：窗口主动断开后桥接必须自行退出，
        // 不等遗留的 stdin 读任务（与 main.rs 对主运行时的处理一致）。
        runtime.shutdown_timeout(std::time::Duration::from_millis(200));
        result
    }
    #[cfg(not(windows))]
    {
        let _ = instance;
        Err(anyhow!("本机 AI 协作仅支持 Windows 10 及以上版本。"))
    }
}

#[cfg(all(test, windows))]
#[path = "../tests/unit/local_mcp.rs"]
mod tests;
