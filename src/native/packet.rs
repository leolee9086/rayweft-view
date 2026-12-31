//! RWAS0002 模型与 RWMT0001 单材质：长度前缀 JSON 元数据、网格和图片布局与 RWAS0001 相同。
//! 材质项改为 {name, settings, maps:[Option<usize>;8], height_map:Option<usize>}，
//! 各索引指向消息末尾编码的图片；单材质消息没有节点和网格，且恰好一个材质。
use super::{Input, Material, Record};
use crate::scene::Document;
use crate::texture::Texture;
use crate::texture_plugins::Snapshot;
use anyhow::{Context, Result, ensure};
use rayweft_material_api::{Recipe, Settings};
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};

pub(crate) const MODEL_MAGIC: &[u8; 8] = b"RWAS0002";
const MATERIAL_MAGIC: &[u8; 8] = b"RWMT0001";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PacketMaterial {
    name: String,
    settings: Settings,
    maps: [Option<usize>; 8],
    height_map: Option<usize>,
}
impl PacketMaterial {
    /// 贴图索引只指向消息末尾的图片；数值边界与材质编辑共用同一套检查。
    fn validate(&self, images: usize) -> Result<()> {
        ensure!(
            self.maps
                .iter()
                .flatten()
                .chain(&self.height_map)
                .all(|&i| i < images),
            "材质贴图引用无效"
        );
        crate::materials::validate(&self.settings)
    }
    /// 原生快照与几何底色只认识单张贴图；完整配方另存 ECS Originals。
    fn palette(&self) -> Material {
        Material {
            name: self.name.clone(),
            color: self.settings.base,
            double: self.settings.double,
            image: self.maps[0],
            // 与 OpenUSD 导入同一规则：非零阈值保留，半透明且无阈值沿用连续 alpha 标记。
            cutoff: (self.settings.cutoff != 0.).then_some(self.settings.cutoff),
        }
    }
    fn recipe(&self, images: &HashMap<usize, Texture>) -> Result<Recipe> {
        let map = |slot: Option<usize>| -> Result<Option<Arc<image::RgbaImage>>> {
            Ok(match slot {
                Some(i) => Some(images.get(&i).context("材质贴图越界")?.pixels().clone()),
                None => None,
            })
        };
        let mut maps: [Option<Arc<image::RgbaImage>>; 8] = Default::default();
        for (out, slot) in maps.iter_mut().zip(self.maps) {
            *out = map(slot)?;
        }
        Ok(Recipe {
            settings: self.settings.clone(),
            maps,
            height_map: map(self.height_map)?,
        })
    }
}

#[derive(Deserialize)]
struct ModelHeader {
    nodes: Vec<Record>,
    // 旧消息只允许节点 0 为根。显式根表让写入端无须创建可选中的文件伪组。
    roots: Option<Vec<usize>>,
    materials: Vec<PacketMaterial>,
    images: usize,
    meshes: usize,
}

/// 单材质消息没有节点和网格：这些字段可以省略，出现时必须为空。
#[derive(Deserialize)]
struct MaterialHeader {
    #[serde(default)]
    nodes: Vec<Record>,
    #[serde(default)]
    roots: Vec<usize>,
    materials: Vec<PacketMaterial>,
    #[serde(default)]
    images: usize,
    #[serde(default)]
    meshes: usize,
}

/// 模型消息入口：RWAS0002，或按旧 RWAS0001 读取的旧消息。
pub(crate) fn decode_model_packet(bytes: &[u8], textures: &Snapshot<'_>) -> Result<Document> {
    if bytes.starts_with(MODEL_MAGIC) {
        return model(bytes, textures);
    }
    super::decode_with(bytes, |input, count| {
        super::read_textures(input, count, textures)
    })
}

/// 读取 RWAS0002：网格和图片与 RWAS0001 相同，材质携带完整配方。
pub(crate) fn model(bytes: &[u8], textures: &Snapshot<'_>) -> Result<Document> {
    let mut input = Input(bytes);
    ensure!(
        input.take(8)? == MODEL_MAGIC,
        "原生模型协议不匹配，请使用同版本读取器"
    );
    let h: ModelHeader = serde_json::from_slice(input.blob()?)?;
    ensure!(
        !h.nodes.is_empty() && h.meshes > 0 && h.meshes <= h.nodes.len(),
        "无效节点或网格数量"
    );
    ensure!(!h.materials.is_empty(), "模型缺少材质");
    ensure!(
        h.roots.as_deref().is_none_or(|r| !r.is_empty()),
        "根节点为空"
    );
    for m in &h.materials {
        m.validate(h.images)?;
    }
    let palette: Vec<Material> = h.materials.iter().map(PacketMaterial::palette).collect();
    let meshes = super::read_meshes(&mut input, h.meshes, &palette)?;
    let images = super::read_textures(&mut input, h.images, textures)?;
    ensure!(images.len() == h.images, "原生资产图像数量不符");
    let images: HashMap<usize, Texture> = images.into_iter().enumerate().collect();
    ensure!(input.0.is_empty(), "资产尾部包含意外数据");
    // 完整材质同时进入 Originals 与 Contents：无编辑器也能出图，保存与追加沿用同一条通路。
    let mut originals = crate::materials::Originals::default();
    let mut items = Vec::with_capacity(h.materials.len());
    for (id, m) in h.materials.iter().enumerate() {
        let recipe = m.recipe(&images)?;
        originals.0.insert(id, recipe.clone());
        items.push((id, m.name.clone(), recipe));
    }
    super::build_model(
        h.nodes,
        h.roots.as_deref(),
        palette,
        originals,
        Some(crate::archive::Contents {
            enabled: true,
            items,
        }),
        meshes,
        images,
    )
}

/// RWMT0001 单材质：返回完整配方，不建立文档。
pub(crate) fn decode_material_packet(bytes: &[u8], textures: &Snapshot<'_>) -> Result<Recipe> {
    let mut input = Input(bytes);
    ensure!(
        input.take(8)? == MATERIAL_MAGIC,
        "单材质协议不匹配，请使用同版本读取器"
    );
    let h: MaterialHeader = serde_json::from_slice(input.blob()?)?;
    ensure!(h.nodes.is_empty(), "单材质消息不能包含节点");
    ensure!(h.roots.is_empty(), "单材质消息不能包含根节点");
    ensure!(h.meshes == 0, "单材质消息不能包含网格");
    ensure!(h.materials.len() == 1, "单材质消息必须恰好包含一个材质");
    let m = &h.materials[0];
    m.validate(h.images)?;
    let images = super::read_textures(&mut input, h.images, textures)?;
    ensure!(images.len() == h.images, "原生资产图像数量不符");
    let images: HashMap<usize, Texture> = images.into_iter().enumerate().collect();
    ensure!(input.0.is_empty(), "资产尾部包含意外数据");
    m.recipe(&images)
}

#[cfg(test)]
#[path = "../../tests/unit/native/packet.rs"]
mod tests;
