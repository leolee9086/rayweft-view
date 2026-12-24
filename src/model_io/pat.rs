//! 仅文件入口处理字节编码。拖放选库、临时导图和写入模型共用同一份解码文本。
//! MCP 已收到 Unicode 正文；模型内嵌条目始终按存档约定的 UTF-8 读取。
use anyhow::{Context, Result, ensure};
use encoding_rs::{Encoding, GB18030};
use rayweft_view::clipping::section::Pattern;
use std::{fs::File, io::Read, path::Path};

pub(crate) fn read_pat(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("无法打开图案：{}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(Pattern::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("读取图案失败：{}", path.display()))?;
    ensure!(bytes.len() <= Pattern::MAX_BYTES, "PAT 文件超过 4 MiB");

    // 有签名时以签名为准，截断的 UTF-8/16 不能再次当作旧字库猜读。
    // 无签名时优先沿用 UTF-8；旧中文 CAD 库的 GBK 属于 GB18030 的子集。
    let text = if let Some((encoding, skip)) = Encoding::for_bom(&bytes) {
        encoding
            .decode_without_bom_handling_and_without_replacement(&bytes[skip..])
            .with_context(|| format!("PAT 的 {} 文本不完整或已损坏", encoding.name()))?
            .into_owned()
    } else {
        match String::from_utf8(bytes) {
            Ok(text) => matching_legacy_text(path, &text).unwrap_or(text),
            Err(err) => GB18030
                .decode_without_bom_handling_and_without_replacement(err.as_bytes())
                .context("无法按 UTF-8 或 GBK/GB18030 读取 PAT，请检查文件或另存为 UTF-8")?
                .into_owned(),
        }
    };
    ensure!(
        !text.contains('\0'),
        "PAT 含空字符，请检查文件或为 UTF-16 添加字节序标记"
    );
    Ok(text)
}

// 少数旧库的名称字节也构成合法 UTF-8。仅当单图案名按旧编码解码后
// 与非 ASCII 文件主名完整一致时采信它；不猜语言，不从路径生成图案名。
// Windows 复制文件会附加“ (2)”等数字后缀，它不属于库内名称。
fn matching_legacy_text(path: &Path, utf8: &str) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    if stem.is_ascii() || utf8.is_ascii() {
        return None;
    }
    let matches_stem = |name: &str| {
        stem == name
            || stem
                .strip_prefix(name)
                .and_then(|s| s.strip_prefix(" ("))
                .and_then(|s| s.strip_suffix(')'))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let names = Pattern::names(utf8).ok()?;
    let [name] = names.as_slice() else {
        return None;
    };
    if name.is_ascii() || matches_stem(name) {
        return None;
    }
    let candidate = GB18030.decode_without_bom_handling_and_without_replacement(name.as_bytes())?;
    if !matches_stem(&candidate) {
        return None;
    }
    GB18030
        .decode_without_bom_handling_and_without_replacement(utf8.as_bytes())
        .map(|s| s.into_owned())
}
