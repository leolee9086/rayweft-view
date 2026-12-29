//! 管道握手：先验协议版本、实例标识与实例令牌，通过后才把字节流交给 MCP。
//!
//! 握手是单行 ASCII：字段用空格分隔，自由文本一律十六进制编码，避免控制字符。
//! 不认识的版本、字段或令牌直接拒绝并关闭连接，绝不回退到裸 MCP。

use super::identity::{self, Identity, PROTOCOL};

/// 握手行最大长度（字节，不含换行）。
pub(crate) const MAX_HEADER: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Info,
    Attach,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) kind: Kind,
    pub(crate) instance: String,
    pub(crate) nonce: String,
    pub(crate) token: String,
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(crate) fn hex_decode(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("十六进制长度不是偶数".into());
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks(2) {
        let hi = hex_digit(pair[0])?;
        let lo = hex_digit(pair[1])?;
        out.push(hi << 4 | lo);
    }
    Ok(out)
}

fn hex_digit(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err("十六进制字符无效".into()),
    }
}

pub(crate) fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn encode_request(kind: Kind, instance: &str, nonce: &str, token: &str) -> String {
    let kind = match kind {
        Kind::Info => "info",
        Kind::Attach => "attach",
    };
    format!("{PROTOCOL} {kind} {instance} {nonce} {token}\n")
}

pub(crate) fn decode_request(line: &str) -> Result<Request, String> {
    let mut parts = line.split(' ');
    let proto = parts.next().unwrap_or("");
    if proto != PROTOCOL {
        return Err(format!("握手协议不匹配（需要 {PROTOCOL}）"));
    }
    let kind = match parts.next() {
        Some("info") => Kind::Info,
        Some("attach") => Kind::Attach,
        _ => return Err("未知的握手类型".into()),
    };
    let instance = parts.next().unwrap_or("").to_string();
    if identity::parse_instance(&instance).is_none() {
        return Err("实例标识格式无效".into());
    }
    let nonce = parts.next().unwrap_or("").to_string();
    if !is_hex(&nonce, 16) {
        return Err("客户端随机数无效".into());
    }
    let token = parts.next().unwrap_or("").to_string();
    if !is_hex(&token, 32) {
        return Err("实例令牌格式无效".into());
    }
    if parts.next().is_some() {
        return Err("握手字段过多".into());
    }
    Ok(Request {
        kind,
        instance,
        nonce,
        token,
    })
}

/// 服务端对客户端的单行应答。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    Ok {
        instance: String,
        nonce: String,
        attached: bool,
        document: String,
    },
    Busy(String),
    Err(String),
}

pub(crate) fn encode_ok(
    identity: &Identity,
    nonce: &str,
    attached: bool,
    document: &str,
) -> String {
    format!(
        "{PROTOCOL} ok {} {nonce} {} {}\n",
        identity.instance,
        u8::from(attached),
        hex_encode(document.as_bytes())
    )
}

pub(crate) fn encode_busy(message: &str) -> String {
    format!("{PROTOCOL} busy {}\n", hex_encode(message.as_bytes()))
}

pub(crate) fn encode_err(message: &str) -> String {
    format!("{PROTOCOL} err {}\n", hex_encode(message.as_bytes()))
}

fn decode_text(hex: &str) -> Result<String, String> {
    let bytes = hex_decode(hex)?;
    String::from_utf8(bytes).map_err(|_| "文本字段不是 UTF-8".to_string())
}

pub(crate) fn decode_reply(line: &str) -> Result<Reply, String> {
    let fields: Vec<&str> = line.splitn(6, ' ').collect();
    if fields.first().copied() != Some(PROTOCOL) {
        return Err("对端不是光纬本机协作端点（握手协议不匹配）".into());
    }
    match fields.get(1).copied() {
        Some("ok") if fields.len() == 6 => {
            let instance = fields[2].to_string();
            if identity::parse_instance(&instance).is_none() {
                return Err("对端实例标识无效".into());
            }
            let nonce = fields[3].to_string();
            if !is_hex(&nonce, 16) {
                return Err("对端随机数无效".into());
            }
            let attached = match fields[4] {
                "0" => false,
                "1" => true,
                _ => return Err("对端附着状态字段无效".into()),
            };
            let document = decode_text(fields[5])?;
            Ok(Reply::Ok {
                instance,
                nonce,
                attached,
                document,
            })
        }
        Some("busy") if fields.len() >= 3 => Ok(Reply::Busy(decode_text(fields[2])?)),
        Some("err") if fields.len() >= 3 => Ok(Reply::Err(decode_text(fields[2])?)),
        _ => Err("对端应答格式无效".into()),
    }
}
