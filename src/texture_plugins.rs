//! 导入能力由插件自行声明。清单发现不触发解码，也不执行模型文件夹里的外部程序。
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Arc, RwLock},
};
pub struct BlockImage {
    pub size: [u32; 2],
    pub range: std::ops::Range<usize>,
    pub format: wgpu::TextureFormat,
}
pub struct Plugin {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub decode: fn(&[u8]) -> Result<gltf::image::Data>,
    pub preview: fn(&[u8]) -> Option<BlockImage>,
}
inventory::collect!(Plugin);
#[path = "plugins/msft-texture-dds/mod.rs"]
mod dds_plugin;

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
        serde_json::json!(self.plugins.iter().map(|p|serde_json::json!({"extension":p.id,"name":p.title,"enabled":self.enabled(p.id),"activated":self.active(p.id),"description":p.description,"source":"builtin"})).collect::<Vec<_>>())
    }
    pub(crate) fn snapshot(&self) -> Vec<&'static Plugin> {
        let s = self.state.read().unwrap();
        self.plugins
            .iter()
            .copied()
            .filter(|p| !s.disabled.contains(p.id))
            .collect()
    }
    pub(crate) fn activate(&self, id: &str) {
        self.state.write().unwrap().active.insert(id.to_owned());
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
        let original = crate::formats::open_scene(&path, &catalog)?;
        assert!(catalog.active(plugin.id));
        let rgba = crate::scene::preview_pixels(original.render_asset.as_deref(), 0, &[])?;
        assert_eq!(rgba.dimensions(), (4, 4));
        assert_eq!(rgba[(0, 0)].0, [255, 0, 0, 255]);
        catalog.set_enabled(plugin.id, false)?;
        assert!(
            crate::formats::open_scene(&path, &catalog)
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
        let embedded = crate::formats::open_scene(&glb, &catalog)?;
        assert_eq!(
            crate::scene::preview_pixels(embedded.render_asset.as_deref(), 0, &[])?,
            rgba
        );
        Ok(())
    }
}
