//! 命名管道服务端：每个连接先做本机握手，再交给宿主提供的会话处理器。

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::identity::Identity;
use super::protocol::{self, Kind, MAX_HEADER};
use super::win;

/// 宿主为一次附着提供的 MCP 服务；`watch` 为真时窗口要求结束该会话。
pub(crate) type Serve = Arc<
    dyn Fn(NamedPipeServer, u64, watch::Receiver<bool>) -> Pin<Box<dyn Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Attached { session: u64 },
    Detached { session: u64 },
    Error(String),
}

struct Attached {
    session: u64,
    close: watch::Sender<bool>,
    /// 协作会话里的连接标识；Host 的 serve 闭包拿到后填入。
    connection: Mutex<Option<crate::collaboration::ConnectionId>>,
    /// 保证 connection_closed 只调用一次（disconnect 与任务收尾竞争时）。
    connection_closed: AtomicBool,
}

/// 窗口端共享状态：文档名、当前附着会话与待处理事件。
pub(crate) struct Shared {
    pub(crate) identity: Identity,
    document: Mutex<String>,
    attached: Mutex<Option<Attached>>,
    next_session: AtomicU64,
    events: Mutex<Vec<Event>>,
    last_error: Mutex<Option<String>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Shared {
    pub(crate) fn new(identity: Identity, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            identity,
            document: Mutex::new(String::new()),
            attached: Mutex::new(None),
            next_session: AtomicU64::new(0),
            events: Mutex::new(Vec::new()),
            last_error: Mutex::new(None),
            wake,
        }
    }

    pub(crate) fn document(&self) -> String {
        self.document.lock().unwrap().clone()
    }

    pub(crate) fn set_document(&self, document: &str) {
        *self.document.lock().unwrap() = document.to_string();
    }

    pub(crate) fn attached(&self) -> Option<u64> {
        self.attached.lock().unwrap().as_ref().map(|a| a.session)
    }

    pub(crate) fn last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap().clone()
    }

    pub(crate) fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    pub(crate) fn push_event(&self, event: Event) {
        {
            let mut events = self.events.lock().unwrap();
            if events.len() >= 64 {
                events.remove(0);
            }
            events.push(event);
        }
        (self.wake)();
    }

    /// 记录并上报一次失败；不会把错误当成正常断开。
    pub(crate) fn note_error(&self, message: impl Into<String>) {
        let message = message.into();
        *self.last_error.lock().unwrap() = Some(message.clone());
        self.push_event(Event::Error(message));
    }

    /// 要求当前附着会话结束：置关闭信号，MCP 传输随即读到 EOF 并取消在途请求。
    pub(crate) fn close_attached(&self) {
        if let Some(attached) = self.attached.lock().unwrap().as_ref() {
            let _ = attached.close.send(true);
        }
    }

    /// 登记本次附着的协作连接标识。若窗口在登记前就已要求断开，立即注销它。
    pub(crate) fn bind_connection(
        &self,
        session: u64,
        conn: crate::collaboration::ConnectionId,
        collaboration: &crate::collaboration::Session,
    ) {
        let attached = self.attached.lock().unwrap();
        let Some(attached) = attached.as_ref() else {
            collaboration.connection_closed(conn);
            return;
        };
        if attached.session != session {
            collaboration.connection_closed(conn);
            return;
        }
        if attached.connection_closed.swap(true, Ordering::SeqCst) {
            let _ = attached;
            collaboration.connection_closed(conn);
            return;
        }
        *attached.connection.lock().unwrap() = Some(conn);
    }

    /// 注销某条连接的协作会话标识，只生效一次。
    /// \`which\` 为 None 表示当前附着连接（窗口主动断开/关闭时同步调用）。
    pub(crate) fn close_connection(
        &self,
        which: Option<u64>,
        collaboration: &crate::collaboration::Session,
    ) {
        let attached = self.attached.lock().unwrap();
        let Some(attached) = attached.as_ref() else {
            return;
        };
        if which.is_some_and(|session| session != attached.session) {
            return;
        }
        if attached.connection_closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let conn = attached.connection.lock().unwrap().take();
        let _ = attached;
        if let Some(conn) = conn {
            collaboration.connection_closed(conn);
        }
    }

    fn detach(&self, session: u64) {
        let mut attached = self.attached.lock().unwrap();
        if attached.as_ref().is_some_and(|a| a.session == session) {
            *attached = None;
            drop(attached);
            self.push_event(Event::Detached { session });
        }
    }
}

/// 接受循环：始终保持一个空闲监听实例，允许多个信息探测排队，但只接受一个附着会话。
pub(crate) async fn run(
    listener: NamedPipeServer,
    shared: Arc<Shared>,
    serve: Serve,
    mut stop: watch::Receiver<bool>,
) {
    let mut listener = listener;
    let mut sessions: JoinSet<()> = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            changed = stop.changed() => {
                let _ = changed;
                break;
            }
            res = listener.connect() => {
                if let Err(e) = res {
                    if !*stop.borrow() {
                        shared.note_error(format!("接受本机协作连接失败：{e}"));
                    }
                    break;
                }
            }
        }
        let connected = listener;
        match win::create_pipe(&shared.identity.pipe, false) {
            Ok(next) => listener = next,
            Err(e) => {
                shared.note_error(format!("重建本机协作监听管道失败：{e}"));
                break;
            }
        }
        let shared_for_task = shared.clone();
        let serve_for_task = serve.clone();
        sessions.spawn(async move { handle(shared_for_task, connected, serve_for_task).await });
        while sessions.try_join_next().is_some() {}
    }
    sessions.abort_all();
}

async fn handle(shared: Arc<Shared>, mut pipe: NamedPipeServer, serve: Serve) {
    let header = match tokio::time::timeout(Duration::from_secs(5), read_header(&mut pipe)).await {
        Ok(Ok(header)) => header,
        Ok(Err(e)) => {
            shared.note_error(format!("读取本机协作握手失败：{e}"));
            return;
        }
        Err(_) => {
            shared.note_error("本机协作握手超时：客户端未在 5 秒内发送握手");
            return;
        }
    };
    let line = String::from_utf8_lossy(&header);
    let request = match protocol::decode_request(&line) {
        Ok(request) => request,
        Err(message) => {
            reject(&mut pipe, &shared, message).await;
            return;
        }
    };
    if request.instance != shared.identity.instance {
        let message = format!(
            "实例标识不匹配：请求 {}，本窗口 {}",
            request.instance, shared.identity.instance
        );
        reject(&mut pipe, &shared, message).await;
        return;
    }
    if request.token != shared.identity.token {
        reject(
            &mut pipe,
            &shared,
            "实例令牌不匹配：拒绝串线或伪造的协作请求".into(),
        )
        .await;
        return;
    }
    match request.kind {
        Kind::Info => {
            let reply = protocol::encode_ok(
                &shared.identity,
                &request.nonce,
                shared.attached().is_some(),
                &shared.document(),
            );
            let _ = write_line(&mut pipe, &reply).await;
        }
        Kind::Attach => {
            let (close, close_rx) = watch::channel(false);
            let mut busy = false;
            let session = {
                let mut attached = shared.attached.lock().unwrap();
                if attached.is_some() {
                    busy = true;
                    0
                } else {
                    let session = shared.next_session.fetch_add(1, Ordering::SeqCst) + 1;
                    *attached = Some(Attached {
                        session,
                        close,
                        connection: Mutex::new(None),
                        connection_closed: AtomicBool::new(false),
                    });
                    session
                }
            };
            if busy {
                let _ = write_line(
                    &mut pipe,
                    &protocol::encode_busy("该窗口已有协作会话附着，请先在窗口中断开"),
                )
                .await;
                return;
            }
            let reply =
                protocol::encode_ok(&shared.identity, &request.nonce, true, &shared.document());
            if let Err(e) = write_line(&mut pipe, &reply).await {
                shared.detach(session);
                shared.note_error(format!("发送本机协作握手应答失败：{e}"));
                return;
            }
            shared.push_event(Event::Attached { session });
            // 即使任务被取消，守卫也会清掉附着状态并上报断开。
            let _guard = AttachGuard {
                shared: shared.clone(),
                session,
            };
            serve(pipe, session, close_rx).await;
        }
    }
}

struct AttachGuard {
    shared: Arc<Shared>,
    session: u64,
}

impl Drop for AttachGuard {
    fn drop(&mut self) {
        self.shared.detach(self.session);
    }
}

async fn reject(pipe: &mut NamedPipeServer, shared: &Shared, message: String) {
    let _ = write_line(pipe, &protocol::encode_err(&message)).await;
    shared.note_error(format!("拒绝本机协作握手：{message}"));
}

async fn read_header(pipe: &mut NamedPipeServer) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = pipe.read(&mut byte).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "客户端在握手完成前断开",
            ));
        }
        match byte[0] {
            b'\n' => break,
            b'\r' => {}
            b => {
                if out.len() >= MAX_HEADER {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "握手过长"));
                }
                out.push(b);
            }
        }
    }
    Ok(out)
}

async fn write_line(pipe: &mut NamedPipeServer, line: &str) -> io::Result<()> {
    pipe.write_all(line.as_bytes()).await?;
    pipe.flush().await
}
