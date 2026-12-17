//! 导入能力由插件自行声明。清单发现不触发解码，也不执行模型文件夹里的外部程序。
pub use crate::texture::Texture;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Arc, RwLock},
};

pub struct Plugin {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// glTF 扩展名只决定纹理源。普通 image 和扩展均须通过签名检查。
    pub extension: Option<&'static str>,
    pub suffixes: &'static [&'static str],
    pub accepts: fn(&[u8]) -> bool,
    pub decode: fn(&[u8]) -> Result<Texture>,
}
inventory::collect!(Plugin);
#[path = "plugins/msft-texture-dds/mod.rs"]
mod dds_plugin;
#[path = "plugins/raster-images/mod.rs"]
mod raster_images;

#[derive(Default)]
struct State {
    disabled: BTreeSet<String>,
    active: BTreeSet<String>,
    error: Option<String>,
}
pub struct Catalog {
    pub plugins: Vec<&'static Plugin>,
    state: RwLock<State>,
    file: Option<PathBuf>,
}
impl Catalog {
    pub fn discover() -> Arc<Self> {
        let mut plugins: Vec<_> = inventory::iter::<Plugin>.into_iter().collect();
        plugins.sort_by_key(|p| p.id);
        let mut state = State::default();
        let file = std::env::var_os("RAYWEFT_SETTINGS_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Rayweft")))
            .map(|p| p.join("disabled-texture-plugins.json"));
        if let Some(p) = &file {
            match std::fs::read(p) {
                Ok(b) => match serde_json::from_slice(&b) {
                    Ok(ids) => state.disabled = ids,
                    Err(e) => state.error = Some(e.to_string()),
                },
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    state.error = Some(e.to_string())
                }
                _ => {}
            }
        }
        Arc::new(Self {
            plugins,
            state: RwLock::new(state),
            file,
        })
    }
    pub fn enabled(&self, id: &str) -> bool {
        !self.state.read().unwrap().disabled.contains(id)
    }
    pub fn active(&self, id: &str) -> bool {
        self.state.read().unwrap().active.contains(id)
    }
    pub fn error(&self) -> Option<String> {
        self.state.read().unwrap().error.clone()
    }
    pub fn set_enabled(&self, id: &str, on: bool) -> Result<()> {
        ensure!(self.plugins.iter().any(|p| p.id == id), "未知纹理扩展");
        let mut s = self.state.write().unwrap();
        ensure!(s.error.is_none(), "配置损坏，未覆盖");
        let mut next = s.disabled.clone();
        if on {
            next.remove(id);
        } else {
            next.insert(id.to_owned());
        }
        if let Some(file) = &self.file {
            let root = file.parent().context("无设置目录")?;
            std::fs::create_dir_all(root)?;
            let mut tmp = tempfile::NamedTempFile::new_in(root)?;
            serde_json::to_writer_pretty(&mut tmp, &next)?;
            tmp.persist(file)?;
        }
        s.disabled = next;
        Ok(())
    }
    pub fn list(&self) -> Value {
        serde_json::json!(self.plugins.iter().map(|p|serde_json::json!({
            "id":p.id, "extension":p.id, "gltf_extension":p.extension, "suffixes":p.suffixes,
            "name":p.title, "enabled":self.enabled(p.id), "activated":self.active(p.id),
            "description":p.description, "source":"linked"
        })).collect::<Vec<_>>())
    }

    /// 只把后缀用于文件选择和拖放路由，解码始终依据内容签名。
    pub fn suffixes(&self) -> Vec<&'static str> {
        self.plugins
            .iter()
            .flat_map(|p| p.suffixes.iter().copied())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn accepts_path(&self, path: &std::path::Path) -> bool {
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| {
                self.plugins
                    .iter()
                    .any(|p| p.suffixes.iter().any(|s| s.eq_ignore_ascii_case(ext)))
            })
    }

    /// 允许宿主直接提供独立插件集。测试和嵌入程序不需要读写进程设置。
    pub fn from_plugins(plugins: impl IntoIterator<Item = &'static Plugin>) -> Result<Arc<Self>> {
        let mut plugins: Vec<_> = plugins.into_iter().collect();
        plugins.sort_by_key(|p| p.id);
        let catalog = Arc::new(Self {
            plugins,
            state: Default::default(),
            file: None,
        });
        catalog.snapshot()?;
        Ok(catalog)
    }

    /// 一次导入只取一次快照。读取任务不持锁，之后的开关只影响新任务。
    pub fn snapshot(&self) -> Result<Snapshot<'_>> {
        let s = self.state.read().unwrap();
        let mut ids = BTreeSet::new();
        let mut enabled = Vec::new();
        for &p in &self.plugins {
            ensure!(
                !p.id.is_empty() && ids.insert(p.id),
                "空或重复的纹理插件 ID：{}",
                p.id
            );
            if !s.disabled.contains(p.id) {
                enabled.push(p);
            }
        }
        Ok(Snapshot {
            catalog: self,
            enabled,
        })
    }
}

pub struct Snapshot<'a> {
    catalog: &'a Catalog,
    enabled: Vec<&'static Plugin>,
}

impl Snapshot<'_> {
    pub fn known_extension(&self, name: &str) -> bool {
        self.catalog
            .plugins
            .iter()
            .any(|p| p.extension == Some(name))
    }

    pub fn supports(&self, name: &str) -> bool {
        self.enabled.iter().any(|p| p.extension == Some(name))
    }

    pub(crate) fn select(&self, tex: &Value) -> Result<Option<&'static str>> {
        let mut selected = None;
        for name in self.enabled.iter().filter_map(|p| p.extension) {
            if tex["extensions"].get(name).is_some() {
                ensure!(
                    selected.is_none_or(|other| other == name),
                    "纹理有多个可用的扩展源"
                );
                selected = Some(name);
            }
        }
        Ok(selected)
    }

    pub fn load(&self, path: &std::path::Path) -> Result<Texture> {
        let bytes = crate::formats::read(path, 1 << 30)?;
        self.resolve(None, &bytes)
            .with_context(|| format!("贴图 {}", path.display()))
    }

    /// 所有来源共用签名匹配。显式声明的扩展还需要解码器确认相应格式。
    pub fn resolve(&self, extension: Option<&str>, bytes: &[u8]) -> Result<Texture> {
        let matches = |p: &&&Plugin| {
            extension.is_none_or(|name| p.extension == Some(name)) && (p.accepts)(bytes)
        };
        let mut found = self.enabled.iter().filter(matches);
        let Some(plugin) = found.next() else {
            if let Some(p) = self.catalog.plugins.iter().find(matches) {
                anyhow::bail!("纹理插件 {} 已禁用", p.id);
            }
            anyhow::bail!("无解码器接受这份纹理 ({})", extension.unwrap_or("image"));
        };
        if let Some(other) = found.next() {
            anyhow::bail!("纹理解码器冲突：{} 和 {}", plugin.id, other.id);
        }
        let image = (plugin.decode)(bytes).with_context(|| format!("{} 解码失败", plugin.id))?;
        self.catalog
            .state
            .write()
            .unwrap()
            .active
            .insert(plugin.id.to_owned());
        Ok(image)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dds_extension_resolves_before_png() -> Result<()> {
        let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let dir = root.path();
        let plugin = inventory::iter::<Plugin>
            .into_iter()
            .find(|p| p.id == "MSFT_texture_dds")
            .unwrap();
        let catalog = Catalog {
            plugins: vec![plugin],
            state: Default::default(),
            file: Some(dir.join("settings.json")),
        };
        // DXT1 单一红色块，外部备用 PNG 故意不存在。
        let mut header = [0u32; 32];
        header[0] = u32::from_le_bytes(*b"DDS ");
        header[1] = 124;
        header[2] = 0x81007;
        header[3] = 4;
        header[4] = 4;
        header[5] = 8;
        header[19] = 32;
        header[20] = 4;
        header[21] = u32::from_le_bytes(*b"DXT1");
        header[27] = 0x1000;
        let mut bytes = bytemuck::cast_slice::<_, u8>(&header).to_vec();
        bytes.extend([0, 248, 0, 0, 0, 0, 0, 0]);
        assert!((plugin.decode)(&bytes[..130]).is_err());
        std::fs::write(dir.join("albedo.dds"), &bytes)?;
        let mut bin = bytemuck::cast_slice::<f32, u8>(&[
            0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 1.,
        ])
        .to_vec();
        std::fs::write(dir.join("g.bin"), &bin)?;
        let mut doc = json!({"asset":{"version":"2.0"},"extensionsUsed":[plugin.id],"extensionsRequired":[plugin.id],"buffers":[{"byteLength":60,"uri":"g.bin"}],"bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":24}],"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]},{"bufferView":1,"componentType":5126,"type":"VEC2","count":3}],"images":[{"uri":"absent.png"},{"uri":"albedo.dds"}],"textures":[{"source":0,"extensions":{"MSFT_texture_dds":{"source":1}}}],"materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],"meshes":[{"primitives":[{"material":0,"attributes":{"POSITION":0,"TEXCOORD_0":1}}]}],"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}]});
        let path = dir.join("a.gltf");
        std::fs::write(&path, serde_json::to_vec(&doc)?)?;
        let original = crate::formats::open_scene(&path, &catalog.snapshot()?)?;
        assert!(catalog.active(plugin.id));
        let rgba = original.images[&0].pixels();
        assert_eq!(rgba.dimensions(), (4, 4));
        assert_eq!(rgba[(0, 0)].0, [255, 0, 0, 255]);
        catalog.set_enabled(plugin.id, false)?;
        assert!(
            crate::formats::open_scene(&path, &catalog.snapshot()?)
                .err()
                .unwrap()
                .to_string()
                .contains("已禁用")
        );
        catalog.set_enabled(plugin.id, true)?;
        bin.extend(&bytes);
        doc["buffers"] = json!([{"byteLength":bin.len()}]);
        doc["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(json!({"buffer":0,"byteOffset":60,"byteLength":bytes.len()}));
        doc["images"][1] = json!({"mimeType":"image/vnd-ms.dds","bufferView":2});
        let glb = dir.join("b.glb");
        std::fs::write(&glb, crate::fbx::pack(doc, bin)?)?;
        let embedded = crate::formats::open_scene(&glb, &catalog.snapshot()?)?;
        assert_eq!(embedded.images[&0].pixels(), rgba);
        Ok(())
    }
}
