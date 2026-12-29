//! 实例标识：每次启动生成新的启动代次，管道名只由已校验的标识派生。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 管道名前缀；完整管道名为 `\\.\pipe\` + 前缀 + 实例标识。
pub(crate) const PIPE_PREFIX: &str = "rayweft-collab-";
/// 握手协议标识；版本不同直接拒绝，不做降级。
pub(crate) const PROTOCOL: &str = "RAYWEFT-COLLAB/1";

/// 一次进程启动（启动代次）对应的实例身份。
///
/// 令牌只在当前登录用户的注册目录中分发，握手时用于确认对端确实是本实例，
/// 防止连到同名伪造管道或串到另一个窗口。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    /// 完整实例标识：`rw-<pid>-<16 位启动代次十六进制>`。
    pub(crate) instance: String,
    /// 给人看的 6 位短码（启动代次末 6 位）。
    pub(crate) short: String,
    /// 实例令牌：32 位十六进制，只在本次进程生命周期内有效。
    pub(crate) token: String,
    /// 本机命名管道全名。
    pub(crate) pipe: String,
}

impl Identity {
    /// 本次启动的新身份。同一进程重复调用也不会复用启动代次。
    pub(crate) fn generate() -> Self {
        let nonce = random_u64();
        let token = ((random_u64() as u128) << 64) | random_u64() as u128;
        Self::from_parts(std::process::id(), nonce, token)
    }

    /// 测试和诊断使用的确定性构造。
    pub(crate) fn from_parts(pid: u32, nonce: u64, token: u128) -> Self {
        let instance = format!("rw-{pid}-{nonce:016x}");
        let short = format!("{:06x}", nonce & 0xff_ffff);
        let token = format!("{token:032x}");
        let pipe = format!(r"\\.\pipe\{PIPE_PREFIX}{instance}");
        Self {
            instance,
            short,
            token,
            pipe,
        }
    }
}

/// 一次随机 64 位值。启动代次和握手随机数只需要不可预测到足以区分进程与请求。
pub(crate) fn random_u64() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(now.as_nanos());
    hasher.write_u32(std::process::id());
    hasher.finish()
}

/// 16 位十六进制握手随机数。
pub(crate) fn random_nonce() -> String {
    format!("{:016x}", random_u64())
}

fn is_lower_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 完整实例标识是否合法。
pub(crate) fn parse_instance(text: &str) -> Option<()> {
    let rest = text.strip_prefix("rw-")?;
    let (pid, nonce) = rest.split_once('-')?;
    if pid.is_empty() || pid.len() > 10 || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !is_lower_hex(nonce, 16) {
        return None;
    }
    Some(())
}

/// 从完整实例标识取 6 位短码。
pub(crate) fn short_code(instance: &str) -> Option<String> {
    parse_instance(instance)?;
    let nonce = instance.rsplit('-').next()?;
    Some(nonce[10..16].to_string())
}

/// 只接受本模块生成的实例标识或短码。路径、主机名、URL 等一律拒绝，
/// 调用方永远只把校验过的标识拼进本机管道名。
pub(crate) fn validate_selector(text: &str) -> Result<(), String> {
    if parse_instance(text).is_some() || is_lower_hex(text, 6) {
        return Ok(());
    }
    let shown: String = text.chars().take(80).collect();
    Err(format!(
        "无效实例标识「{shown}」：只接受 --mcp-list 显示的本机实例标识或 6 位短码；不接受管道路径、主机名或远程地址。"
    ))
}

/// 只由已校验的完整实例标识派生本机管道全名；任何非本机写法都返回 None。
pub(crate) fn pipe_name(instance: &str) -> Option<String> {
    parse_instance(instance)?;
    Some(format!(r"\\.\pipe\{PIPE_PREFIX}{instance}"))
}
