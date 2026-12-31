//! 只读虚拟目录。按签名选标准解包器，任何资源都不解包到磁盘或回退到本机路径。
use anyhow::{Context, Result, bail, ensure};
use sevenz_rust2::{ArchiveReader, Password};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read, Seek},
    path::Path,
};
use zip::ZipArchive;

const MAX_FILES: usize = 65_536;
const MAX_ENTRY: u64 = 1 << 30;
const MAX_TOTAL: u64 = 3 << 30;
type Source = BufReader<File>;
enum Container {
    Zip(ZipArchive<Source>),
    Seven(Box<ArchiveReader<Source>>),
}

#[derive(Default)]
struct Index {
    names: Vec<String>,
    entries: HashMap<String, (usize, u64, usize)>,
    basenames: HashMap<String, Option<usize>>,
    total: u64,
}

fn relative(path: &str) -> Option<String> {
    let path = path.replace(char::from(92), "/");
    if path.len() > 4096 || path.starts_with('/') || path.contains([':', char::from(0)]) {
        return None;
    }
    let mut parts = Vec::new();
    for p in path.split('/') {
        match p {
            ".." => return None,
            "." | "" => (),
            _ => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

impl Index {
    fn add(&mut self, index: usize, raw: &str, size: u64) -> Result<()> {
        ensure!(
            size <= MAX_ENTRY && self.total + size <= MAX_TOTAL,
            "归档解压体积超出预算"
        );
        self.total += size;
        let name = relative(raw).context("归档包含不安全的资源名")?;
        let key = name.to_lowercase();
        let id = self.names.len();
        self.basenames
            .entry(key.rsplit('/').next().unwrap().to_owned())
            .and_modify(|v| *v = None)
            .or_insert(Some(id));
        ensure!(
            self.entries.insert(key, (index, size, id)).is_none(),
            "归档资源名有歧义：{name}"
        );
        self.names.push(name);
        Ok(())
    }
}

pub struct Archive {
    source: Container,
    index: Index,
    remaining: u64,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = BufReader::new(File::open(path).context("打开资产")?);
        ensure!(file.get_ref().metadata()?.len() <= MAX_TOTAL, "归档过大");
        let mut magic = [0; 6];
        file.read_exact(&mut magic).context("归档头被截断")?;
        file.rewind()?;
        let mut index = Index::default();
        let source = if magic.starts_with(&[80, 75, 3, 4]) {
            let zip = ZipArchive::new(file).context("读取 ZIP 目录失败")?;
            ensure!(zip.len() <= MAX_FILES, "ZIP 条目过多");
            for i in 0..zip.len() {
                let e = zip.by_index_data(i)?;
                ensure!(!e.encrypted(), "受保护的 ZIP 资源不支持导入");
                ensure!(!e.is_symlink(), "不支持归档链接");
                if e.is_dir() {
                    continue;
                }
                index.add(i, &text(e.name_raw())?, e.size())?;
            }
            Container::Zip(zip)
        } else if magic == [55, 122, 188, 175, 39, 28] {
            let seven = ArchiveReader::new_with_memory_limit(file, Password::empty(), 128 * 1024)
                .context("无法读取 7z 目录（不支持受保护的内容）")?;
            let meta = seven.archive();
            ensure!(meta.files.len() <= MAX_FILES, "7z 条目过多");
            for (i, e) in meta.files.iter().enumerate() {
                if e.is_directory() {
                    continue;
                }
                ensure!(
                    !e.is_anti_item() && !meta.is_file_encrypted(i),
                    "不支持受保护或删除标记的 7z 资源"
                );
                index.add(i, e.name(), e.size())?;
            }
            Container::Seven(Box::new(seven))
        } else {
            bail!("不是支持的普通 ZIP/7z 归档")
        };
        ensure!(!index.names.is_empty(), "归档内没有资源");
        Ok(Self {
            source,
            index,
            remaining: MAX_TOTAL,
        })
    }
    pub fn names(&self) -> &[String] {
        &self.index.names
    }

    /// 先查材质条目的相对路径，再查根路径。只在无歧义时允许旧版包按文件名引用。
    pub fn resolve(&self, base: &str, resource: &str) -> Option<String> {
        let key = relative(resource)?.to_lowercase();
        let index = &self.index;
        let by_key = |k: &str| index.entries.get(k).map(|e| e.2);
        let id = base
            .rsplit_once('/')
            .and_then(|(dir, _)| by_key(&format!("{}/{key}", dir.to_lowercase())))
            .or_else(|| by_key(&key))
            .or_else(|| *index.basenames.get(key.rsplit('/').next()?)?)?;
        Some(index.names[id].clone())
    }

    pub fn read(&mut self, entry: &str) -> Result<Vec<u8>> {
        let (i, size, _) = *self
            .index
            .entries
            .get(&entry.to_lowercase())
            .context("未找到包内资源")?;
        self.remaining = self
            .remaining
            .checked_sub(size)
            .context("累计解压量超出预算")?;
        let data = match &mut self.source {
            Container::Zip(zip) => {
                let mut data = Vec::with_capacity(size.min(1 << 20) as usize);
                zip.by_index(i)?
                    .take(size + 1)
                    .read_to_end(&mut data)
                    .context("读取 ZIP 资源失败")?;
                data
            }
            Container::Seven(seven) => {
                let original = seven.archive().files[i].name().to_owned();
                seven.read_file(&original)?
            }
        };
        ensure!(data.len() as u64 == size, "归档资源长度不符");
        Ok(data)
    }
}

/// 保留中文材质名；错误编码不以替换字符悄悄合并引用。
pub fn text(bytes: &[u8]) -> Result<String> {
    use encoding_rs::{Encoding, GBK};
    if let Some((enc, skip)) = Encoding::for_bom(bytes) {
        return enc
            .decode_without_bom_handling_and_without_replacement(&bytes[skip..])
            .map(|s| s.into_owned())
            .context("资源文本编码错误");
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Ok(s.to_owned());
    }
    GBK.decode_without_bom_handling_and_without_replacement(bytes)
        .map(|s| s.into_owned())
        .context("不支持的资源文本编码")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn sample(paths: &[&str]) -> Result<Archive> {
        let mut temp = tempfile::NamedTempFile::new()?;
        let mut out = ZipWriter::new(temp.as_file_mut());
        for p in paths {
            out.start_file(*p, SimpleFileOptions::default())?;
            out.write_all(p.as_bytes())?;
        }
        out.finish()?;
        Archive::open(temp.path())
    }

    #[test]
    fn virtual_paths() -> Result<()> {
        let mut ar = sample(&["p/a.jpg", "q/a.jpg", "q/纹理.PNG"])?;
        assert_eq!(
            ar.resolve("p/info.json", "./A.jpg").as_deref(),
            Some("p/a.jpg")
        );
        assert!(ar.resolve("", "a.jpg").is_none());
        assert_eq!(ar.resolve("", "纹理.png").as_deref(), Some("q/纹理.PNG"));
        assert!(ar.resolve("", "../纹理.png").is_none());
        assert!(ar.resolve("", "D:/纹理.png").is_none());
        assert_eq!(ar.read("P/A.jpg")?, b"p/a.jpg");
        assert!(sample(&["../bad"]).is_err());
        assert!(sample(&["foo", "FOO"]).is_err());
        Ok(())
    }
    #[test]
    fn limits_and_boms() {
        assert!(Index::default().add(0, "mesh", MAX_ENTRY + 1).is_err());
        assert_eq!(text(&[255, 254, 65, 0]).unwrap(), "A");
        assert_eq!(text(&[239, 187, 191, 65]).unwrap(), "A");
        assert!(text(&[255, 254, 65]).is_err());
    }
}
