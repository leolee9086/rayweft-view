//! 内置的纯 Rust SketchUp 读取器。缓存仍复用原生资产格式，不持有输入文档或解析器。
use crate::{import::ModelFormat, scene::Document};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

mod convert;

#[derive(Default)]
pub struct SketchUp(std::sync::Mutex<Option<PathBuf>>);

// 成功选定的目录只在这一代导入插件内复用。目录被清理时重新选址，
// 临时故障不作永久负缓存。锁不跨文件读取、场景转换和解码。
fn cache_root(
    slot: &std::sync::Mutex<Option<PathBuf>>,
    probe: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let mut root = slot.lock().unwrap_or_else(|err| err.into_inner());
    if !root.as_ref().is_some_and(|path| path.is_dir()) {
        *root = probe();
    }
    root.clone()
}
impl ModelFormat for SketchUp {
    fn extensions(&self) -> &'static [&'static str] {
        &["skp"]
    }
    fn import(
        &self,
        path: &Path,
        textures: &crate::texture_plugins::Snapshot<'_>,
        notify: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document> {
        let cache = if std::env::var_os("RAYWEFT_NO_SKP_CACHE").is_none() {
            cache_root(&self.0, || {
                // 目录名随转换输出变化：v1 的条目可能仍带着宿主不认识的 TGA 贴图字节。
                crate::cache::directory("AssetCache/skpwright-v2")
            })
            .and_then(|dir| match crate::cache::key(path) {
                Ok(key) => Some((dir, key)),
                Err(e) => {
                    eprintln!("SKP 缓存不可用：{e}");
                    None
                }
            })
        } else {
            None
        };
        if let Some((root, key)) = &cache {
            let entry = root.join(key);
            // 直接打开，避免命中时额外的 stat；暂时读不到也不能当作损坏删除。
            match std::fs::read(&entry) {
                Ok(bytes) => match crate::native::decode(&bytes, textures) {
                    Ok(doc) => {
                        crate::diagnostic!("skp_cache=hit");
                        return Ok(doc);
                    }
                    Err(e) if e.is::<crate::native::TextureError>() => return Err(e),
                    Err(e) => {
                        eprintln!("SKP 缓存损坏，重新读取：{e}");
                        if let Err(err) = std::fs::remove_file(&entry) {
                            eprintln!("失效缓存清理失败：{err}");
                        }
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => eprintln!("SKP 缓存读取失败：{err}"),
            }
        }
        let bytes = convert::encode(path, notify)
            .with_context(|| format!("解析 SketchUp {}", path.display()))?;
        notify("解析场景与实例");
        let doc = crate::native::decode(&bytes, textures)?;
        if let Some((root, key)) = cache
            && crate::cache::key(path).is_ok_and(|now| now == key)
        {
            // 仅缓存开启时持久化原始消息；校验后原子发布，不作为渲染输入。
            let entry = root.join(key);
            let store = || -> std::io::Result<()> {
                use std::io::Write;
                let mut tmp = tempfile::NamedTempFile::new_in(&root)?;
                tmp.write_all(&bytes)?;
                tmp.persist_noclobber(&entry).map_err(|e| e.error)?;
                Ok(())
            };
            match store() {
                Ok(()) => {
                    crate::diagnostic!("skp_cache=stored");
                    if let Err(e) = crate::cache::trim(&root, &entry) {
                        eprintln!("SKP 缓存维护：{e}")
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => eprintln!("SKP 缓存写入失败：{e}"),
            }
        }
        Ok(doc)
    }
}

#[cfg(test)]
#[path = "../tests/unit/sketchup.rs"]
mod tests;
