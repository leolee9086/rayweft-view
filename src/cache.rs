//! 持久化只是一项优化。目录不可写时继续使用原始加载路径。
use anyhow::{Context, Result};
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
    // 目录存在并不意味着当前进程可以新建临时文件。用与实际缓存发布相同的
    // 创建方式探测，关闭时删除探针；绝不把显式指定的缓存根重定向到别处。
    let writable = |root: &Path| -> std::io::Result<()> {
        fs::create_dir_all(root)?;
        tempfile::NamedTempFile::new_in(root)?.close()
    };
    match writable(&path) {
        Ok(()) => Some(path),
        Err(e) => {
            eprintln!("缓存目录 {}：{e}", path.display());
            if custom.is_some() || e.kind() != std::io::ErrorKind::PermissionDenied {
                return None;
            }
            let path = env::current_exe().ok()?.parent()?.join("cache").join(kind);
            writable(&path)
                .map_err(|e| eprintln!("便携缓存：{e}"))
                .ok()?;
            Some(path)
        }
    }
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

// 使用文件版本而不是重读整个建筑模型。插件升级、模型另存和 SDK 切换都会改变键。
pub(crate) fn key(path: &Path, reader: &Path) -> Result<String> {
    if let Some(dll) = env::var_os("SKETCHUP_API_DLL").filter(|x| !x.is_empty()) {
        return identify(path, reader, Path::new(&dll));
    } else if let Some(root) = env::var_os("ProgramFiles") {
        let sdk = fs::read_dir(PathBuf::from(root).join("SketchUp"))?
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("SketchUp "))
            .map(|e| e.path().join("SketchUpAPI.dll"))
            .filter(|p| p.is_file())
            .max()
            .context("缺少 SketchUp SDK")?;
        return identify(path, reader, &sdk);
    }
    anyhow::bail!("缺少 SketchUp SDK 目录")
}
fn identify(path: &Path, reader: &Path, sdk: &Path) -> Result<String> {
    let mut hash = md5::Context::new();
    hash.consume(b"skp-v1");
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
    add(sdk)?;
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
mod tests {
    use super::*;
    #[test]
    fn edits_invalidate_scene_cache() -> Result<()> {
        let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let files = ["模型.skp", "reader.exe", "api.dll"].map(|name| d.path().join(name));
        for file in &files {
            fs::write(file, b"initial")?;
        }
        let key = || identify(&files[0], &files[1], &files[2]);
        let mut prior = key()?;
        assert_eq!(prior, key()?);
        for file in &files {
            fs::write(file, b"new version")?;
            let changed = key()?;
            assert_ne!(changed, prior);
            prior = changed;
        }
        Ok(())
    }
}
