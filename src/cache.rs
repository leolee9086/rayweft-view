//! 持久化只是一项优化。目录不可写时继续使用原始加载路径。
use anyhow::Result;
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::SystemTime,
};
use threert_render::gpu::GpuOptions;

pub(crate) fn directory(kind: &str) -> Option<PathBuf> {
    let custom = env::var_os("RAYWEFT_CACHE");
    let path = PathBuf::from(custom.clone().or_else(|| env::var_os("LOCALAPPDATA"))?)
        .join("Rayweft")
        .join(kind);
    select_cache(
        path,
        custom.is_some(),
        || {
            // 换发行目录也应复用同一用户的管线，不从公共临时目录装载驱动数据。
            (kind == "PipelineCache")
                .then(env::home_dir)
                .flatten()
                .filter(|home| home.is_absolute())
                .map(|home| home.join(".cache").join("Rayweft").join(kind))
        },
        || Some(env::current_exe().ok()?.parent()?.join("cache").join(kind)),
        |root| {
            fs::create_dir_all(root)?;
            tempfile::NamedTempFile::new_in(root)?.close()
        },
    )
}

fn select_cache(
    primary: PathBuf,
    explicit: bool,
    user: impl FnOnce() -> Option<PathBuf>,
    portable: impl FnOnce() -> Option<PathBuf>,
    mut writable: impl FnMut(&Path) -> std::io::Result<()>,
) -> Option<PathBuf> {
    match writable(&primary) {
        Ok(()) => return Some(primary),
        Err(e) => {
            eprintln!("缓存目录 {}：{e}", primary.display());
            if explicit || e.kind() != std::io::ErrorKind::PermissionDenied {
                return None;
            }
        }
    }
    // 仅默认位置拒绝访问时回退；便携目录是最后一站。
    user()
        .into_iter()
        .chain(std::iter::once_with(portable).flatten())
        .find(|dir| {
            writable(dir)
                .inspect_err(|e| eprintln!("备用缓存目录 {}：{e}", dir.display()))
                .is_ok()
        })
}
pub(crate) fn gpu_options() -> GpuOptions {
    let mut opts = GpuOptions::from_env();
    // 保留 ThreeRT 原生参数；显式空字符串禁用。驱动兼容性与校验由内核负责。
    if env::var_os("THREERT_PIPELINE_CACHE").is_none() {
        opts.pipeline_cache = directory("PipelineCache");
    }
    if let Some(path) = &opts.pipeline_cache {
        crate::diagnostic!("pipeline_cache_dir={}", path.display());
    }
    opts
}

// 读取器和转换逻辑已链接在主程序内；文件身份、大小和写入时间使缓存随两者更新失效。
pub(crate) fn key(path: &Path) -> Result<String> {
    identify(path, &env::current_exe()?)
}
fn identify(path: &Path, reader: &Path) -> Result<String> {
    let mut hash = md5::Context::new();
    hash.consume(b"skpwright-rwas-v1");
    let mut add = |p: &Path| -> Result<()> {
        let p = p.canonicalize()?;
        let meta = p.metadata()?;
        hash.consume(p.as_os_str().as_encoded_bytes());
        hash.consume(meta.len().to_le_bytes());
        hash.consume(
            meta.modified()?
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
        Ok(())
    };
    add(path)?;
    add(reader)?;
    Ok(format!("{:x}.rwas", hash.finalize()))
}
// 只清理由当前版本创建的缓存文件，文档不持有缓存文件。
pub(crate) fn trim(dir: &Path, keep: &Path) -> Result<()> {
    let mut entries = Vec::new();
    let mut size = 0u64;
    for e in fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        if p.extension().is_none_or(|s| s != "rwas")
            || !p
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            || !e.file_type()?.is_file()
        {
            continue;
        }
        let meta = e.metadata()?;
        size += meta.len();
        if p != keep {
            entries.push((meta.modified()?, meta.len(), p));
        }
    }
    entries.sort_unstable();
    for (_, bytes, p) in entries {
        if size <= 4u64 << 30 {
            break;
        }
        fs::remove_file(p)?;
        size -= bytes;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/cache.rs"]
mod tests;
