//! 目标只在选择时产生一次。编码器取得的是临时文件，永远拿不到原件的写句柄。
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// 明确区分「否，换个名字」和「取消整次操作」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Replace,
    Reselect,
    Cancel,
}

#[derive(Debug)]
pub enum Selection {
    Ready(Vec<Target>),
    Reselect,
    Cancel,
}

#[derive(Clone, Debug)]
pub struct Target {
    path: PathBuf,
    original: Option<Version>,
}

/// 用确认时的卷和文件编号协调同一进程里的不同编码器。不同路径别名也能命中。
/// 锁只保护在途集合，不跨文件操作。另一个提交者遇到冲突时直接要求重新选择。
struct Commit((u64, u64));
static COMMITTING: std::sync::Mutex<std::collections::BTreeSet<(u64, u64)>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

impl Commit {
    fn begin(identity: (u64, u64)) -> Result<Self> {
        let mut active = COMMITTING.lock().unwrap();
        ensure!(
            active.insert(identity),
            "原件正在由另一个任务替换，请重新选择"
        );
        Ok(Self(identity))
    }
}

impl Drop for Commit {
    fn drop(&mut self) {
        COMMITTING.lock().unwrap().remove(&self.0);
    }
}

/// 相同路径不代表同一份文件。摄影可能在确认后很久才提交。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    identity: (u64, u64),
    len: u64,
    modified: SystemTime,
}

#[cfg(windows)]
fn identity(file: &File, _: &fs::Metadata) -> std::io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // 只借用当前文件句柄；卷号与索引来自同一个已打开的文件。
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Ok((info.dwVolumeSerialNumber.into(), index))
}

#[cfg(unix)]
fn identity(_: &File, meta: &fs::Metadata) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Ok((meta.dev(), meta.ino()))
}

// Windows 上能打开文件读内容，不代表能用同目录临时文件替换它。
// 同一个短借句柄验证共享删除并读取身份；不设置自动删除，也不持有它等待确认。
#[cfg(windows)]
fn open_original(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_READ};

    fs::OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | DELETE)
        .open(path)
}

#[cfg(not(windows))]
fn open_original(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

fn version(path: &Path) -> Result<Option<Version>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(value) => value,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(metadata.is_file(), "目标不是可替换的普通文件");
    ensure!(
        !metadata.permissions().readonly(),
        "文件只读，请换名或解除只读"
    );
    let file = open_original(path).context("无法替换原件，请检查文件占用或权限")?;
    let meta = file.metadata()?;
    Ok(Some(Version {
        identity: identity(&file, &meta)?,
        len: meta.len(),
        modified: meta.modified()?,
    }))
}

/// 专属配置由应用拥有更新权，无交互框。与导出使用相同的刷盘、临时文件及版本复查。
pub fn save_settings(path: &Path, encode: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let parent = path.parent().context("缺少配置目录")?;
    fs::create_dir_all(parent)?;
    Target {
        path: path.into(),
        original: version(path)?,
    }
    .publish(encode)
}

fn directory(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

// 所有发布路径共用一次编码和刷盘。只有成功完成这两步的临时文件才能参与更名。
fn stage<T>(
    dir: &Path,
    encode: impl FnOnce(&mut File) -> Result<T>,
) -> Result<(tempfile::NamedTempFile, T)> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("无法在 {} 建立临时文件", dir.display()))?;
    let value = encode(tmp.as_file_mut())?;
    tmp.flush()?;
    tmp.as_file().sync_all().context("临时文件写盘失败")?;
    Ok((tmp, value))
}

fn publish_error(path: &Path, error: std::io::Error) -> anyhow::Error {
    anyhow::Error::new(error).context(format!(
        "发布 {} 失败，请检查文件占用、权限或同名冲突",
        path.display()
    ))
}

/// 只用于自动命名。候选名称由调用方提供，显式选定的文件仍走 Target。
/// 以实际发布为准：撞名只换目的地，不重编码、不预占空文件，也不覆盖已有内容。
pub fn publish_available(
    preferred: PathBuf,
    alternatives: impl IntoIterator<Item = PathBuf>,
    encode: impl FnOnce(&mut File) -> Result<()>,
) -> Result<PathBuf> {
    // 即使时钟停住或调用方一直给出同一个名字，也不能无限占用写槽。
    const MAX_ATTEMPTS: usize = 32;
    let dir = directory(&preferred).to_owned();
    let (mut tmp, ()) = stage(&dir, encode)?;
    let names = std::iter::once(preferred).chain(alternatives);
    for path in names.take(MAX_ATTEMPTS) {
        ensure!(directory(&path) == dir, "自动命名不能改变保存目录");
        match tmp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => tmp = e.file,
            Err(e) => return Err(publish_error(&path, e.error)),
        }
    }
    anyhow::bail!("{} 内的候选文件名已被占用，请重试", dir.display())
}

/// 整批目的地的检查结果。只有完成冲突确认后才能取出可发布的目标。
/// 将文件检查与询问分开，避免把询问本身的系统错误误报成可换名的冲突。
pub struct Candidates(Vec<Target>);

impl Candidates {
    /// 每次开始检查一个文件之前都允许调用方撤回。已进入的文件系统调用自然返回；
    /// 既不继续访问其余文件，也不交出部分候选。
    pub fn inspect_while(
        paths: Vec<PathBuf>,
        mut live: impl FnMut() -> bool,
    ) -> Result<Option<Self>> {
        ensure!(!paths.is_empty(), "没有保存目标");
        let mut targets = Vec::with_capacity(paths.len());
        for path in paths {
            if !live() {
                return Ok(None);
            }
            let original =
                version(&path).with_context(|| format!("无法保存到 {}", path.display()))?;
            targets.push(Target { path, original });
        }
        Ok(Some(Self(targets)))
    }

    pub fn decide(self, ask: impl FnOnce(&[&Path]) -> Result<Decision>) -> Result<Selection> {
        let targets = self.0;
        let conflicts: Vec<_> = targets
            .iter()
            .filter(|t| t.original.is_some())
            .map(Target::path)
            .collect();
        if !conflicts.is_empty() {
            match ask(&conflicts)? {
                Decision::Reselect => return Ok(Selection::Reselect),
                Decision::Cancel => return Ok(Selection::Cancel),
                Decision::Replace => {}
            }
        }
        Ok(Selection::Ready(targets))
    }
}

impl Target {
    /// 脚本和协议只拥有新建权。预检用于尽早拒绝；提交本身也必须禁止覆盖。
    pub fn new_file(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        ensure!(
            !path.try_exists()?,
            "{} 已存在，请使用新文件名",
            path.display()
        );
        Ok(Self {
            path,
            original: None,
        })
    }

    /// 全部路径已带最终后缀。只确认此时存在的文件；后出现的同名文件仍受保护。
    pub fn select(
        paths: Vec<PathBuf>,
        confirm: impl FnOnce(&[&Path]) -> Result<Decision>,
    ) -> Result<Selection> {
        match Candidates::inspect_while(paths, || true)? {
            Some(candidates) => candidates.decide(confirm),
            None => Ok(Selection::Cancel),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn directory(&self) -> &Path {
        directory(&self.path)
    }

    /// 成功返回意味着编码、刷盘、同目录发布全部完成。失败由临时文件自行回收。
    pub fn publish<T>(&self, encode: impl FnOnce(&mut File) -> Result<T>) -> Result<T> {
        let (tmp, value) = stage(self.directory(), encode)?;
        let saved = if let Some(original) = &self.original {
            // 只在复查和更名之间持有声明。编码和刷盘可并行；不承诺跨进程比较并交换。
            let _claim = Commit::begin(original.identity)?;
            ensure!(
                version(&self.path)
                    .with_context(|| format!("发布 {} 前无法复查原件", self.path.display()))?
                    .as_ref()
                    == Some(original),
                "{} 在确认后已改变，请重新选择",
                self.path.display()
            );
            tmp.persist(&self.path)
        } else {
            tmp.persist_noclobber(&self.path)
        };
        saved.map_err(|e| publish_error(&self.path, e.error))?;
        Ok(value)
    }
}

#[cfg(test)]
mod tests;
