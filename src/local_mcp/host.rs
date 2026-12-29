//! 普通窗口宿主：一次启用、关闭、断连与命令服务托管。

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};

use anyhow::{Context as _, Result, anyhow};
use cordis_commands::Commands;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::watch;

use super::identity::Identity;
use super::registry::Registry;
use super::server::{self, Event, Serve, Shared};
use super::win;

/// 普通窗口的本机协作宿主。
///
/// 一次启用对应一个监听管道；同一时刻只接受一个附着会话（第二个附着返回忙碌）。
/// 断连只结束该会话的 MCP 服务，窗口本身与人的编辑不受影响。
pub(crate) struct Host {
    identity: Identity,
    shared: Arc<Shared>,
    handle: tokio::runtime::Handle,
    registry: Result<Registry, String>,
    session: crate::collaboration::Session,
    running: Option<Running>,
}

struct Running {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

/// 给 UI 的状态快照；纯内存读取，不等待异步任务。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    /// 完整实例标识（含启动代次）。
    pub(crate) instance: String,
    /// 6 位短码。
    pub(crate) short: String,
    /// 是否已允许本机协作并正在监听。
    pub(crate) enabled: bool,
    /// 当前附着会话代数；None 表示未附着。
    pub(crate) session: Option<u64>,
    /// 当前文档名（未知时 None）。
    pub(crate) document: Option<String>,
    /// 最近一次错误（握手拒绝、管道失败等）。
    pub(crate) last_error: Option<String>,
}

impl Host {
    pub(crate) fn new(
        handle: tokio::runtime::Handle,
        wake: Arc<dyn Fn() + Send + Sync>,
        session: crate::collaboration::Session,
    ) -> Self {
        Self::with_registry(handle, wake, session, Registry::user())
    }

    pub(crate) fn with_registry(
        handle: tokio::runtime::Handle,
        wake: Arc<dyn Fn() + Send + Sync>,
        session: crate::collaboration::Session,
        registry: Result<Registry, String>,
    ) -> Self {
        let identity = Identity::generate();
        let shared = Arc::new(Shared::new(identity.clone(), wake));
        Self {
            identity,
            shared,
            handle,
            registry,
            session,
            running: None,
        }
    }

    pub(crate) fn status(&self) -> Status {
        let document = self.shared.document();
        Status {
            instance: self.identity.instance.clone(),
            short: self.identity.short.clone(),
            enabled: self.running.is_some(),
            session: self.shared.attached(),
            document: (!document.is_empty()).then_some(document),
            last_error: self.shared.last_error(),
        }
    }

    /// 载入、切换或关闭文档时更新，供 --mcp-list 显示与握手应答。
    pub(crate) fn set_document(&mut self, title: Option<&str>) {
        self.shared.set_document(title.unwrap_or(""));
    }

    /// 取走连接建立、断开与错误事件（由唤醒回调驱动 UI 线程调用）。
    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        self.shared.take_events()
    }

    /// 开始允许本机协作。同步创建管道并发布实例注册项，失败立即返回错误；
    /// 命令服务只在连接通过握手后于运行时线程托管。
    pub(crate) fn enable(&mut self, commands: Arc<Commands>) -> Result<()> {
        if self.running.is_some() {
            return Ok(());
        }
        let registry = self.registry.as_ref().map_err(|e| anyhow!("{e}"))?;
        // 上一次 disable 的监听任务由运行时异步回收；紧接着重新启用时短暂重试，
        // 避免旧实例尚未释放就被“first instance”保护误拒。
        let listener = {
            let mut attempt = 0;
            loop {
                let created = {
                    let _enter = self.handle.enter();
                    win::create_pipe(&self.identity.pipe, true)
                };
                match created {
                    Ok(listener) => break listener,
                    Err(e) if attempt < 10 => {
                        attempt += 1;
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        if attempt == 10 {
                            return Err(e).context("创建仅当前用户可访问的本机协作管道失败");
                        }
                    }
                    Err(e) => {
                        return Err(e).context("创建仅当前用户可访问的本机协作管道失败");
                    }
                }
            }
        };
        if let Err(e) = registry.publish(&self.identity, &self.shared.document()) {
            drop(listener);
            return Err(anyhow!("写入本机协作注册项失败：{e}"));
        }
        let (stop, stop_rx) = watch::channel(false);
        let shared = self.shared.clone();
        let shared_for_serve = self.shared.clone();
        let session = self.session.clone();
        let bus = commands;
        let serve: Serve = Arc::new(move |pipe, session_id, close| {
            let bus = bus.clone();
            let session = session.clone();
            let shared = shared_for_serve.clone();
            Box::pin(async move {
                let conn = session.connection_opened();
                shared.bind_connection(session_id, conn, &session);
                let mut guard = ConnectionGuard {
                    shared: shared.clone(),
                    session_id,
                    session: session.clone(),
                    closed: false,
                };
                let (gone, _gone_rx) = watch::channel(false);
                let mut shutdown_rx = gone.subscribe();
                let transport = ControlledPipe::new(pipe, close, gone);
                let shutdown = async move {
                    let _ = shutdown_rx.wait_for(|value| *value).await;
                    // 先作废该连接在协作会话里的等待，再让 MCP 服务取消在途请求。
                    guard.close();
                };
                let _ = cordis_mcp::serve_until(bus, tokio::io::split(transport), shutdown).await;
            })
        });
        let task = self
            .handle
            .spawn(server::run(listener, shared, serve, stop_rx));
        self.running = Some(Running { stop, task });
        Ok(())
    }

    /// 关闭本机协作：同步作废协作会话等待、注销当前连接，再结束监听、断开传输、撤销注册项。
    pub(crate) fn disable(&mut self) {
        if let Some(running) = self.running.take() {
            self.session.disconnect_all();
            self.shared.close_connection(None, &self.session);
            self.shared.close_attached();
            let _ = running.stop.send(true);
            running.task.abort();
            if let Ok(registry) = &self.registry {
                registry.withdraw(&self.identity.instance);
            }
        }
    }

    /// 断开当前附着的桥接会话并同步注销该连接，但保持允许本机协作与监听。
    pub(crate) fn disconnect(&mut self) {
        if self.running.is_some() {
            self.shared.close_connection(None, &self.session);
            self.shared.close_attached();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.disable();
    }
}

/// 保证无论正常结束、取消还是任务被 abort，都会把连接关闭告知协作会话；
/// 若窗口的 disconnect/disable 已同步注销，则不会重复调用。
struct ConnectionGuard {
    shared: Arc<Shared>,
    session_id: u64,
    session: crate::collaboration::Session,
    closed: bool,
}

impl ConnectionGuard {
    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.shared
                .close_connection(Some(self.session_id), &self.session);
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.close();
    }
}

/// 让窗口主动结束一个已附着 MCP 会话：关闭信号触发后读端返回 EOF、写端报断开；
/// 桥接端断开时也会在读到 EOF/错误时立即发出 `gone` 信号。
/// rmcp 收到 EOF 后默认会排空在途应答，因此由 shutdown 先取消服务令牌，
/// 让在途命令的 future 立刻被 drop（绝不发送 Message::Disconnect 或退出窗口）。
struct ControlledPipe {
    inner: NamedPipeServer,
    closed: bool,
    close: Pin<Box<dyn Future<Output = Result<(), watch::error::RecvError>> + Send>>,
    gone: watch::Sender<bool>,
}

impl ControlledPipe {
    fn new(
        inner: NamedPipeServer,
        mut close: watch::Receiver<bool>,
        gone: watch::Sender<bool>,
    ) -> Self {
        Self {
            inner,
            closed: false,
            close: Box::pin(async move { close.changed().await.map(|_| ()) }),
            gone,
        }
    }

    fn mark_gone(&self) {
        let _ = self.gone.send(true);
    }

    fn poll_close(&mut self, cx: &mut TaskContext<'_>) -> bool {
        if !self.closed
            && let Poll::Ready(_) = self.close.as_mut().poll(cx)
        {
            self.closed = true;
            self.mark_gone();
        }
        self.closed
    }
}

impl AsyncRead for ControlledPipe {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.poll_close(cx) {
            return Poll::Ready(Ok(()));
        }
        let before = buf.filled().len();
        let result = Pin::new(&mut this.inner).poll_read(cx, buf);
        match &result {
            Poll::Ready(Ok(())) if buf.filled().len() == before => this.mark_gone(),
            Poll::Ready(Err(_)) => this.mark_gone(),
            _ => {}
        }
        result
    }
}

impl AsyncWrite for ControlledPipe {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "本机协作会话已断开",
            )));
        }
        Pin::new(&mut this.inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}
