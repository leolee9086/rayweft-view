//! 桥接侧：发现存活实例、附着指定实例并把 stdio 转发到命名管道。

use std::io;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

use super::identity;
use super::protocol::{self, Kind, MAX_HEADER, Reply};
use super::registry::{Entry, Registry};

/// 经管道握手确认过的存活实例。
#[derive(Debug)]
pub(crate) struct Live {
    pub(crate) entry: Entry,
    pub(crate) attached: bool,
    pub(crate) document: String,
}

async fn connect(pipe: &str) -> io::Result<NamedPipeClient> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match ClientOptions::new().open(pipe) {
            Ok(client) => return Ok(client),
            Err(e)
                if e.raw_os_error()
                    == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32)
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn exchange(client: &mut NamedPipeClient, entry: &Entry, kind: Kind) -> Result<Reply> {
    let nonce = identity::random_nonce();
    let line = protocol::encode_request(kind, &entry.instance, &nonce, &entry.token);
    client
        .write_all(line.as_bytes())
        .await
        .context("发送本机协作握手失败")?;
    let _ = client.flush().await;
    let header = tokio::time::timeout(Duration::from_secs(3), read_header(client))
        .await
        .map_err(|_| anyhow!("等待窗口的握手应答超时"))?
        .context("读取窗口握手应答失败")?;
    let reply =
        protocol::decode_reply(&String::from_utf8_lossy(&header)).map_err(|e| anyhow!("{e}"))?;
    if let Reply::Ok {
        instance,
        nonce: echoed,
        ..
    } = &reply
    {
        ensure!(
            instance == &entry.instance,
            "对端实例不匹配：期望 {}，实际 {instance}（已中止，防止串窗）",
            entry.instance
        );
        ensure!(
            echoed == &nonce,
            "对端没有回显本次握手随机数（已中止，防止串线）"
        );
    }
    Ok(reply)
}

/// 通过管道握手探测一个实例；注册文件存在不代表实例存活。
pub(crate) async fn probe(entry: &Entry) -> Result<Live> {
    let pipe = identity::pipe_name(&entry.instance).ok_or_else(|| anyhow!("实例标识无效"))?;
    let mut client = connect(&pipe)
        .await
        .with_context(|| format!("连接实例 {} 失败", entry.instance))?;
    match exchange(&mut client, entry, Kind::Info).await? {
        Reply::Ok {
            attached, document, ..
        } => Ok(Live {
            entry: entry.clone(),
            attached,
            document,
        }),
        Reply::Busy(message) => Err(anyhow!("实例 {} 忙碌：{message}", entry.instance)),
        Reply::Err(message) => Err(anyhow!("实例 {} 拒绝握手：{message}", entry.instance)),
    }
}

/// 只返回经握手确认的存活实例；陈旧或伪造的注册项被跳过。
pub(crate) async fn list_live(registry: &Registry) -> Vec<Live> {
    let mut out = Vec::new();
    for entry in registry.entries() {
        if let Ok(live) = probe(&entry).await {
            out.push(live);
        }
    }
    out
}

/// 明确解析目标：完整实例标识或唯一短码；没有或歧义都报错，绝不猜。
pub(crate) fn resolve(registry: &Registry, selector: &str) -> Result<Entry> {
    let matched = registry.resolve(selector).map_err(|e| anyhow!(e))?;
    match matched.len() {
        0 => bail!(
            "没有找到实例「{selector}」。请确认该窗口已开启本机 AI 协作，并用 --mcp-list 查看实例标识。"
        ),
        1 => Ok(matched.into_iter().next().expect("唯一匹配")),
        n => {
            let all: Vec<String> = matched.iter().map(|e| e.instance.clone()).collect();
            bail!(
                "短码「{selector}」匹配到 {n} 个实例，请改用完整的实例标识：{}",
                all.join("、")
            )
        }
    }
}

/// 附着到指定实例：握手确认实例标识与随机数后才返回可供 MCP 使用的字节流。
pub(crate) async fn open(entry: &Entry) -> Result<NamedPipeClient> {
    let pipe = identity::pipe_name(&entry.instance).ok_or_else(|| anyhow!("实例标识无效"))?;
    let mut client = connect(&pipe).await.with_context(|| {
        format!(
            "连接实例 {} 失败（窗口可能已关闭本机协作或已退出）",
            entry.instance
        )
    })?;
    match exchange(&mut client, entry, Kind::Attach).await? {
        Reply::Ok { attached: true, .. } => Ok(client),
        Reply::Ok {
            attached: false, ..
        } => bail!("实例 {} 没有确认附着", entry.instance),
        Reply::Busy(message) => bail!("实例 {} 已有协作会话：{message}", entry.instance),
        Reply::Err(message) => bail!("实例 {} 拒绝附着：{message}", entry.instance),
    }
}

/// 把 stdio（或测试替身）与管道双向转发。
///
/// 客户端关闭标准输入时无法半关闭命名管道，因此短暂等待收尾应答后结束整个桥接；
/// 窗口关闭协作或关闭连接时读端结束，桥接退出。两种情况都不触碰窗口生命周期。
pub(crate) async fn bridge<S, I, O>(client: S, input: I, output: O) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    I: AsyncRead + Unpin,
    O: AsyncWrite + Unpin,
{
    let (mut from_pipe, mut to_pipe) = tokio::io::split(client);
    let mut input = input;
    let mut output = output;
    let to_server = async move {
        let result = tokio::io::copy(&mut input, &mut to_pipe).await;
        // 保持写端存活到 bridge 结束，避免提前关闭导致收尾应答丢失。
        drop(to_pipe);
        result
    };
    let from_server = async move {
        let result = tokio::io::copy(&mut from_pipe, &mut output).await;
        let _ = output.flush().await;
        result
    };
    tokio::pin!(to_server);
    tokio::pin!(from_server);
    tokio::select! {
        result = &mut to_server => match result {
            Ok(_) => {
                let _ = tokio::time::timeout(Duration::from_millis(400), &mut from_server).await;
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            Err(e) => Err(anyhow!("转发标准输入到窗口失败：{e}")),
        },
        result = &mut from_server => match result {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            Err(e) => Err(anyhow!("转发窗口应答到标准输出失败：{e}")),
        },
    }
}

async fn read_header(pipe: &mut NamedPipeClient) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = pipe.read(&mut byte).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "对端在握手应答前断开",
            ));
        }
        match byte[0] {
            b'\n' => break,
            b'\r' => {}
            b => {
                if out.len() >= MAX_HEADER {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "握手应答过长"));
                }
                out.push(b);
            }
        }
    }
    Ok(out)
}
