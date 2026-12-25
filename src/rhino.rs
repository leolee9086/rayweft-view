//! Rhino 3DM 由可移除的独立插件解码，应用只接收通用的原生几何协议。
use crate::{import::ModelFormat, scene::Document};
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub struct Rhino(PathBuf);
impl Rhino {
    pub fn discover() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?.join("plugins/rhino");
        let reader = dir.join("rayweft-3dm.exe");
        reader.is_file().then_some(Self(reader))
    }
}

impl ModelFormat for Rhino {
    fn extensions(&self) -> &'static [&'static str] {
        &["3dm"]
    }
    fn import(
        &self,
        path: &Path,
        textures: &crate::texture_plugins::Snapshot<'_>,
        notify: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document> {
        notify("读取 Rhino 曲面、网格、块和材质");
        // 嵌入图只在本次导入的私有目录解包；进程异常退出也由宿主收回。
        let temp = tempfile::Builder::new().prefix("rayweft-3dm-").tempdir()?;
        let mut cmd = Command::new(&self.0);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let output = cmd
            .arg(std::path::absolute(path)?)
            .arg(temp.path())
            .current_dir(self.0.parent().context("3DM 插件路径无效")?)
            .output()
            .context("无法启动 3DM 读取器")?;
        let message = String::from_utf8_lossy(&output.stderr);
        ensure!(
            output.status.success(),
            "3DM 读取失败（{}）：{}",
            output.status,
            message.trim()
        );
        if !message.is_empty() {
            eprintln!("3DM：{}", message.trim());
        }
        notify("解析场景与实例");
        crate::native::decode(&output.stdout, textures)
    }
}
