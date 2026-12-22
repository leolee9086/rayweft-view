//! Poly Haven 公共目录。只在用户按下浏览按钮时联网；完整天球按需下载。
use crate::environment::Panorama;
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    convert::Infallible,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub struct CatalogPlugin;
#[derive(Default)]
pub struct Catalog {
    cache: Option<PathBuf>,
}
impl Service for Catalog {
    const NAME: &'static str = "rayweft/sky/polyhaven";
}
impl Plugin for CatalogPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _publication = ctx.provide(Arc::new(Catalog::default()))?;
        Ok(())
    }
}
#[derive(Deserialize)]
struct Metadata {
    name: String,
    thumbnail_url: Option<String>,
    tags: Option<Vec<String>>,
    category: Option<String>,
}
#[derive(Clone)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub search: String,
    thumb: Option<String>,
}
impl Entry {
    /// 创建在线目录条目，供目录解析与浏览器状态测试共享。
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        search: impl Into<String>,
        thumbnail_url: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            search: search.into(),
            thumb: thumbnail_url,
        }
    }
}
#[derive(Deserialize)]
struct FileInfo {
    url: String,
    size: usize,
    md5: String,
}
#[derive(Deserialize)]
struct Files {
    hdri: BTreeMap<String, BTreeMap<String, FileInfo>>,
}
fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 120
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
impl Catalog {
    fn root(&self) -> Result<PathBuf> {
        if let Some(cache) = &self.cache {
            return Ok(cache.clone());
        }
        let path = PathBuf::from(
            std::env::var_os("RAYWEFT_CACHE")
                .or_else(|| std::env::var_os("LOCALAPPDATA"))
                .context("缺少本地缓存目录")?,
        )
        .join("Rayweft/PolyHaven");
        if let Err(err) = fs::create_dir_all(&path) {
            if err.kind() != std::io::ErrorKind::PermissionDenied
                || std::env::var_os("RAYWEFT_CACHE").is_some()
            {
                return Err(err.into());
            }
            // 应用数据目录只读时仅尝试可执行文件旁的便携缓存。
            let portable = std::env::current_exe()?
                .parent()
                .context("无法定位程序目录")?
                .join("cache/PolyHaven");
            fs::create_dir_all(&portable).context("缓存目录不可写，请配置 RAYWEFT_CACHE")?;
            return Ok(portable);
        }
        Ok(path)
    }
}
fn download(url: &str, max: u64) -> Result<Vec<u8>> {
    ensure!(
        [
            "https://api.polyhaven.com/",
            "https://cdn.polyhaven.com/",
            "https://dl.polyhaven.org/"
        ]
        .iter()
        .any(|host| url.starts_with(host)),
        "非官方资源地址"
    );
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(75)))
        .max_redirects(0)
        .build()
        .into();
    let mut response = agent
        .get(url)
        .header(
            "User-Agent",
            concat!(
                "Rayweft View/",
                env!("CARGO_PKG_VERSION"),
                " (https://github.com/leolee9086/rayweft-view)"
            ),
        )
        .call()?;
    ensure!(
        response.status().is_success(),
        "资源请求失败：{}",
        response.status()
    );
    Ok(response.body_mut().with_config().limit(max).read_to_vec()?)
}
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("缓存路径错误")?)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.persist(path)?;
    Ok(())
}
fn parse(bytes: &[u8]) -> Result<Vec<Entry>> {
    let data: BTreeMap<String, Metadata> = serde_json::from_slice(bytes)?;
    let list: Vec<_> = data
        .into_iter()
        .filter(|(id, _)| valid(id))
        .map(|(id, m)| {
            let search = format!(
                "{} {} {} {}",
                id,
                m.name,
                m.category.unwrap_or_default(),
                m.tags.unwrap_or_default().join(" ")
            )
            .to_lowercase();
            Entry::new(id, m.name, search, m.thumbnail_url)
        })
        .collect();
    ensure!(!list.is_empty(), "目录为空");
    Ok(list)
}
impl Catalog {
    pub fn list(&self, refresh: bool) -> Result<Vec<Entry>> {
        let file = self.root()?.join("catalog.json");
        if !refresh
            && let Ok(bytes) = fs::read(&file)
            && let Ok(entries) = parse(&bytes)
        {
            return Ok(entries);
        }
        let bytes = download("https://api.polyhaven.com/assets?t=hdris", 16 * 1024 * 1024)?;
        let entries = parse(&bytes)?;
        save(&file, &bytes)?;
        Ok(entries)
    }
    pub fn thumbnail(&self, item: &Entry) -> Result<egui::ColorImage> {
        ensure!(valid(&item.id), "资源 ID 错误");
        let path = self.root()?.join(format!("thumb-{}.webp", item.id));
        let cached = fs::read(&path).ok();
        let bytes = match &cached {
            Some(b) => b.clone(),
            None => download(
                item.thumb.as_deref().context("缺少预览地址")?,
                2 * 1024 * 1024,
            )?,
        };
        let decoder = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()?
            .into_decoder()?;
        let (w, h) = image::ImageDecoder::dimensions(&decoder);
        ensure!(w <= 1024 && h <= 1024, "缩略图尺寸超限");
        let img = image::DynamicImage::from_decoder(decoder)?;
        // 面板槽位为 66 逻辑像素，后台等比缩小到 2 倍显示尺寸。小图直接复用。
        let preview = if w.max(h) > 132 {
            img.thumbnail(132, 132).into_rgba8()
        } else {
            img.into_rgba8()
        };
        if cached.is_none() {
            save(&path, &bytes)?;
        }
        Ok(egui::ColorImage::from_rgba_unmultiplied(
            [preview.width() as usize, preview.height() as usize],
            preview.as_raw(),
        ))
    }
    pub fn load(&self, id: &str, res: &str) -> Result<Panorama> {
        ensure!(
            valid(id) && matches!(res, "1k" | "2k" | "4k" | "8k"),
            "资源名称或分辨率错误"
        );
        let path = self.root()?.join(format!("{id}-{res}.hdr"));
        if path.exists()
            && let Ok(map) = Panorama::load(&path)
        {
            return Ok(map);
        }
        let files: Files = serde_json::from_slice(&download(
            &format!("https://api.polyhaven.com/files/{id}"),
            4 * 1024 * 1024,
        )?)?;
        let f = files
            .hdri
            .get(res)
            .and_then(|r| r.get("hdr"))
            .context("此分辨率暂无 HDR")?;
        ensure!((1..=192 * 1024 * 1024).contains(&f.size), "文件大小超限");
        let bytes = download(&f.url, f.size as u64 + 1)?;
        ensure!(
            bytes.len() == f.size
                && format!("{:x}", md5::compute(&bytes)).eq_ignore_ascii_case(&f.md5),
            "文件完整性校验失败"
        );
        let mut temp = tempfile::Builder::new()
            .suffix(".hdr")
            .tempfile_in(self.root()?)?;
        temp.write_all(&bytes)?;
        temp.flush()?;
        let mut map = Panorama::load(temp.path())?;
        map.name = format!("{id}-{res}.hdr");
        temp.persist(&path)?;
        Ok(map)
    }
}

#[cfg(test)]
#[path = "../tests/unit/catalog.rs"]
mod tests;
