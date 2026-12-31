//! 通用进程式资产插件。只信任用户安装到程序旁的代码，不从文档或当前工作目录发现。
//! 清单不启动进程，模型和材质各自拥有后缀；打开中的文档不再持有插件。
use super::Importers;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    #[serde(rename = "model.import")]
    Model,
    #[serde(rename = "material.import")]
    Material,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Model => "model.import",
            Self::Material => "material.import",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capability {
    #[serde(rename = "type")]
    kind: Kind,
    extensions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    protocol: u32,
    id: String,
    version: String,
    executable: String,
    capabilities: Vec<Capability>,
}

pub(super) struct Reader {
    id: String,
    version: String,
    executable: PathBuf,
    claims: BTreeSet<(Kind, String)>,
}

impl Reader {
    fn parse(dir: &Path) -> Result<Self> {
        let manifest = dir.join("plugin.json");
        ensure!(
            manifest.canonicalize()?.parent() == Some(dir),
            "清单不在插件目录中"
        );
        let file = File::open(manifest)?;
        ensure!(file.metadata()?.len() <= 64 * 1024, "插件清单过大");
        let m: Manifest = serde_json::from_reader(std::io::BufReader::new(file))?;
        ensure!(m.protocol == 1, "不支持的插件协议：{}", m.protocol);
        ensure!(
            !m.version.is_empty()
                && !m.id.is_empty()
                && m.id.len() <= 96
                && m.id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "插件标识或版本无效"
        );
        let exe = &m.executable;
        ensure!(
            exe.ends_with(".exe")
                && exe
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "读取器必须是包内可执行文件"
        );
        let executable = dir.join(exe).canonicalize().context("插件读取器丢失")?;
        ensure!(
            executable.parent() == Some(dir) && executable.is_file(),
            "读取器不在插件目录中"
        );
        let mut claims = BTreeSet::new();
        for cap in m.capabilities {
            ensure!(!cap.extensions.is_empty(), "缺少格式扩展名");
            for ext in cap.extensions {
                ensure!(
                    (1..=24).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric()),
                    "无效的文件扩展名"
                );
                ensure!(
                    claims.insert((cap.kind, ext.to_ascii_lowercase())),
                    "插件重复声明格式"
                );
            }
        }
        ensure!(!claims.is_empty(), "插件未声明能力");
        Ok(Self {
            id: m.id,
            version: m.version,
            executable,
            claims,
        })
    }

    pub(super) fn extensions(&self, kind: Kind) -> impl Iterator<Item = &str> {
        self.claims
            .iter()
            .filter(move |(k, _)| *k == kind)
            .map(|(_, s)| s.as_str())
    }
    pub(super) fn has(&self, kind: Kind, ext: &str) -> bool {
        self.extensions(kind).any(|s| s.eq_ignore_ascii_case(ext))
    }

    /// 单次调用有独立输出位置。控制台不传二进制；失败、切换文档及超时均不提交结果。
    pub(super) fn read(
        &self,
        kind: Kind,
        path: &Path,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>> {
        ensure!(!cancel(), "读取已取消");
        let scratch = tempfile::Builder::new()
            .prefix("rayweft-asset-")
            .tempdir()?;
        let output = scratch.path().join("payload");
        let log = scratch.path().join("diagnostics");
        let mut cmd = Command::new(&self.executable);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let start = Instant::now();
        let mut child = cmd
            .current_dir(scratch.path())
            .arg(kind.name())
            .arg(std::path::absolute(path)?)
            .arg(&output)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&log)?)
            .spawn()
            .with_context(|| format!("启动插件 {} 失败", self.id))?;
        const LIMIT: u64 = 2 << 30;
        let status = loop {
            let stopped = cancel();
            let timed_out = start.elapsed() > Duration::from_secs(300);
            let too_large = output.metadata().is_ok_and(|m| m.len() > LIMIT)
                || log.metadata().is_ok_and(|m| m.len() > 1 << 20);
            if stopped || timed_out || too_large {
                let _ = child.kill();
                let _ = child.wait();
                if stopped {
                    bail!("读取已取消");
                }
                if timed_out {
                    bail!("插件 {} 读取超时", self.id);
                }
                bail!("插件 {} 输出过大", self.id);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err.into());
                }
            }
        };
        let mut bytes = Vec::new();
        File::open(log)?.take(16 * 1024).read_to_end(&mut bytes)?;
        let message = String::from_utf8_lossy(&bytes);
        ensure!(
            status.success(),
            "{} 读取失败（{status}）：{}",
            self.id,
            message.trim()
        );
        if !message.trim().is_empty() {
            eprintln!("{}：{}", self.id, message.trim());
        }
        ensure!(output.symlink_metadata()?.is_file(), "插件没有输出普通文件");
        let file = File::open(output)?;
        let len = file.metadata()?.len();
        ensure!((16..=LIMIT).contains(&len), "无效的资产长度");
        let mut data = Vec::new();
        data.try_reserve_exact(usize::try_from(len)?)?;
        file.take(len + 1).read_to_end(&mut data)?;
        ensure!(
            data.len() as u64 == len && !cancel(),
            "资产不完整或读取已取消"
        );
        Ok(data)
    }
}

impl Importers {
    /// 注册事务以整个包为单位，坏包不影响内置格式。目录移除或放置 disabled 标记后重启生效。
    pub fn discover_packages(&mut self, root: &Path) -> Result<Vec<String>> {
        if !root.try_exists()? {
            return Ok(Vec::new());
        }
        let root = root.canonicalize()?;
        let mut list = fs::read_dir(&root)?
            .map(|d| d.map(|x| x.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        list.sort();
        let mut rejected = Vec::new();
        for dir in list {
            if !dir.is_dir() || !dir.join("plugin.json").is_file() || dir.join("disabled").exists()
            {
                continue;
            }
            let result = (|| -> Result<()> {
                let real = dir.canonicalize()?;
                ensure!(real.parent() == Some(&root), "插件目录越界");
                let reader = Reader::parse(&real)?;
                ensure!(
                    !self
                        .readers
                        .iter()
                        .any(|r| r.id.eq_ignore_ascii_case(&reader.id)),
                    "插件标识冲突"
                );
                for (kind, ext) in &reader.claims {
                    let conflict = match kind {
                        Kind::Model => self.extensions().any(|e| e.eq_ignore_ascii_case(ext)),
                        Kind::Material => self
                            .material_extensions()
                            .iter()
                            .any(|e| e.eq_ignore_ascii_case(ext)),
                    };
                    ensure!(
                        !conflict
                            && !self
                                .textures
                                .suffixes()
                                .iter()
                                .any(|e| e.eq_ignore_ascii_case(ext)),
                        "格式冲突：{ext}"
                    );
                }
                self.readers.push(reader);
                Ok(())
            })();
            if let Err(err) = result {
                rejected.push(format!("{}：{err:#}", dir.display()));
            }
        }
        Ok(rejected)
    }
    /// 已注册的能力而非磁盘上的候选项；无窗口与窗口使用同一份快照。
    pub fn asset_plugins(&self) -> serde_json::Value {
        let external: Vec<_> = self
            .readers
            .iter()
            .map(|r| {
                serde_json::json!({
                    "id":r.id, "version":r.version,
                    "models":r.extensions(Kind::Model).collect::<Vec<_>>(),
                    "materials":r.extensions(Kind::Material).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::json!({"external":external,"models":self.extensions().collect::<Vec<_>>(),"materials":self.material_extensions()})
    }
    pub(super) fn discover_installed(&mut self) -> Result<()> {
        let exe = std::env::current_exe()?;
        let root = exe.parent().context("应用目录未知")?.join("plugins");
        for reason in self.discover_packages(&root)? {
            eprintln!("略过资产插件：{reason}");
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/asset_packages.rs"]
mod tests;
