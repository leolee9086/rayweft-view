//! 仅在创建推理会话时检查本机模型。验证过的清单同时约束张量偏移、尺寸与分片名称。
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

// AirDryingFish/opendlss-nr-client 2bf94b1c 的静态导出格式，310.8.0、71 块、153 张量。
const MANIFEST: &str = "8239b5a6b9412d980f1e205b5146dd7a32a38be4e2d443921fac5514d041a549";

pub fn verify(dir: &Path) -> Result<()> {
    let mut bytes = Vec::new();
    File::open(dir.join("manifest.json"))
        .context("缺少 NR 模型清单")?
        .take(1024 * 1024)
        .read_to_end(&mut bytes)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == MANIFEST,
        "模型清单与 OpenDLSS-NR 310.8.0 导出版本不符"
    );
    let manifest: serde_json::Value = serde_json::from_slice(&bytes)?;
    let mut chunk = vec![0u8; 256 * 1024];
    for stage in manifest["stages"].as_array().context("无模型分片")? {
        let name = stage["file"].as_str().context("无分片名")?;
        let mut file =
            File::open(dir.join("model").join(name)).with_context(|| format!("缺少 {name}"))?;
        ensure!(
            Some(file.metadata()?.len()) == stage["packedByteLength"].as_u64(),
            "{name} 长度异常"
        );
        let mut hash = Sha256::new();
        loop {
            let n = file.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            hash.update(&chunk[..n]);
        }
        ensure!(
            stage["sha256"] == format!("{:x}", hash.finalize()),
            "{name} 摘要不符"
        );
    }
    Ok(())
}
