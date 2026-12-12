//! SketchUp 原生插件只从程序旁固定位置发现，不在模型目录搜索程序。
use crate::{import::ModelFormat, scene::Document};
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub struct SketchUp(PathBuf, cordis::Context);
impl SketchUp {
    pub fn discover(ctx: cordis::Context) -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let reader = exe.parent()?.join("plugins/sketchup/rayweft-skp.exe");
        reader.is_file().then_some(Self(reader, ctx))
    }
}
impl ModelFormat for SketchUp {
    fn extensions(&self) -> &'static [&'static str] {
        &["skp"]
    }
    fn open(&self, path: &Path) -> Result<Document> {
        self.open_reporting(path, &|_| {})
    }
    fn open_reporting(
        &self,
        path: &Path,
        notify: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("rayweft-skp-");
        let cache = if std::env::var_os("RAYWEFT_NO_SKP_CACHE").is_none() {
            crate::cache::directory("AssetCache/skp-v1").and_then(|dir| {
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
        // 将任务目录放在缓存所在卷。硬链接发布和保活均不复制模型内容。
        if let Some((root, key)) = &cache {
            let entry = root.join(key);
            if entry.is_file()
                && let Ok(dir) = builder.tempdir_in(root)
                && std::fs::hard_link(&entry, dir.path().join("scene.glb")).is_ok()
            {
                match Document::from_sketchup(dir) {
                    Ok(doc) => {
                        println!("skp_cache=hit");
                        return Ok(doc);
                    }
                    Err(e) => {
                        eprintln!("SKP 缓存损坏，重新读取：{e}");
                        if let Err(err) = std::fs::remove_file(&entry) {
                            eprintln!("失效缓存清理失败：{err}");
                        }
                    }
                }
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
        cmd.arg(path).arg(dir.path().join("scene.glb"));
        // 每次任务重新解析服务，卸载后不保留旧传输；进行中的任务持有独立租约。
        let messages = self
            .1
            .try_service::<cordis_process_messages::Messages>()
            .ok();
        let result = cordis_process_messages::run(&mut cmd, messages.as_deref(), &|code| {
            let label = match code {
                1 => "读取 SketchUp 模型",
                2 => "提取组件、材质与贴图",
                3 => "打包模型资源",
                _ => return,
            };
            println!("skp_stage={code}");
            notify(label);
        })
        .context("无法启动 SKP 读取器")?;
        ensure!(
            result.status.success(),
            "SKP 读取失败（{}）：{}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
        println!("skp={}", String::from_utf8_lossy(&result.stdout).trim());
        notify("解析场景与实例");
        let source = dir.path().join("scene.glb");
        let doc = Document::from_sketchup(dir)?;
        if let Some((root, key)) = cache
            && crate::cache::key(path, &self.0).is_ok_and(|now| now == key)
        {
            let entry = root.join(key);
            match std::fs::hard_link(source, &entry) {
                Ok(()) => {
                    println!("skp_cache=stored");
                    if let Err(e) = crate::cache::trim(&root, &entry) {
                        eprintln!("SKP 缓存维护：{e}");
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => eprintln!("SKP 缓存写入失败：{e}"),
            }
        }
        Ok(doc)
    }
}
