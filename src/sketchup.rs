//! SketchUp 原生插件只从程序旁固定位置发现，不在模型目录搜索程序。
use crate::{import::ModelFormat, scene::Document};
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub struct SketchUp(PathBuf, cordis::Context, std::sync::Mutex<Option<PathBuf>>);

// 成功选定的目录只在这一代导入插件内复用。目录被清理时重新选址，
// 临时故障不作永久负缓存。锁不跨资产读取、解码和子进程执行。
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
impl SketchUp {
    pub fn discover(ctx: cordis::Context) -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let reader = exe.parent()?.join("plugins/sketchup/rayweft-skp.exe");
        reader
            .is_file()
            .then_some(Self(reader, ctx, Default::default()))
    }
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
        let mut builder = tempfile::Builder::new();
        builder.prefix("rayweft-skp-");
        let cache = if std::env::var_os("RAYWEFT_NO_SKP_CACHE").is_none() {
            cache_root(&self.2, || crate::cache::directory("AssetCache/skp-v2")).and_then(|dir| {
                match crate::cache::key(path, &self.0) {
                    Ok(key) => Some((dir, key)),
                    Err(e) => {
                        eprintln!("SKP 缓存不可用：{e}");
                        None
                    }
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
        let working = match &cache {
            Some((root, _)) => builder.tempdir_in(root),
            None => builder.tempdir(),
        };
        let dir = match working {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                builder.tempdir_in(self.0.parent().context("插件目录")?)?
            }
            Err(e) => return Err(e.into()),
        };
        let mut cmd = Command::new(&self.0);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        // 直接传输入路径给 SDK，无文件大小预检、无原件复制、无固定解析超时。
        cmd.arg(path).arg(dir.path());
        // 每次任务重新解析服务，卸载后不保留旧传输；进行中的任务持有独立租约。
        let messages = self
            .1
            .try_service::<cordis_process_messages::Messages>()
            .ok();
        let result = cordis_process_messages::run(&mut cmd, messages.as_deref(), &|code| {
            let label = match code {
                1 => "读取 SketchUp 模型",
                2 => "提取组件、材质与贴图",
                3 => "传输网格与贴图",
                _ => return,
            };
            crate::diagnostic!("skp_stage={code}");
            notify(label);
        })
        .context("无法启动 SKP 读取器")?;
        ensure!(
            result.status.success(),
            "SKP 读取失败（{}）：{}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
        crate::diagnostic!("skp={}", String::from_utf8_lossy(&result.stderr).trim());
        notify("解析场景与实例");
        let doc = crate::native::decode(&result.stdout, textures)?;
        if let Some((root, key)) = cache
            && crate::cache::key(path, &self.0).is_ok_and(|now| now == key)
        {
            // 仅缓存开启时持久化原始消息；校验后原子发布，不作为渲染输入。
            let entry = root.join(key);
            let store = || -> std::io::Result<()> {
                use std::io::Write;
                let mut tmp = tempfile::NamedTempFile::new_in(&root)?;
                tmp.write_all(&result.stdout)?;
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
#[test]
fn cache_directory_is_scoped_and_retryable() -> Result<()> {
    let slot = Default::default();
    assert!(cache_root(&slot, || None).is_none());
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let root = dir.path().to_owned();
    assert_eq!(cache_root(&slot, || Some(root.clone())), Some(root.clone()));
    assert_eq!(cache_root(&slot, || panic!("不应重复探测")), Some(root));
    dir.close()?;
    assert!(cache_root(&slot, || None).is_none());
    Ok(())
}
