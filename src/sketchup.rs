//! SketchUp 原生插件只从程序旁固定位置发现，不在模型目录搜索程序。
use crate::{import::ModelFormat, scene::Document};
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub struct SketchUp(PathBuf);
impl SketchUp {
    pub fn discover() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let reader = exe.parent()?.join("plugins/sketchup/rayweft-skp.exe");
        reader.is_file().then_some(Self(reader))
    }
}
impl ModelFormat for SketchUp {
    fn extensions(&self) -> &'static [&'static str] {
        &["skp"]
    }
    fn open(&self, path: &Path) -> Result<Document> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("rayweft-skp-");
        let dir = match builder.tempdir() {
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
        let result = cmd
            .arg(path)
            .arg(dir.path().join("scene.glb"))
            .output()
            .context("无法启动 SKP 读取器")?;
        ensure!(
            result.status.success(),
            "SKP 读取失败（{}）：{}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
        println!("skp={}", String::from_utf8_lossy(&result.stdout).trim());
        Document::from_sketchup(dir)
    }
}
