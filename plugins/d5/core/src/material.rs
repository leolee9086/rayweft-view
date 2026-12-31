//! D5 材质（D5A `info.json` 的 `materialData`、D5M `material.json`）到光纬 `Material` 的共享映射。
//!
//! 只用 D5 自己声明的参数：数值来自 `matInfo`/`matInfo2` 参数表，贴图来自包内相对路径。
//! 没有对应参数的光纬字段保持 `Settings::default()`；表达不了的语义写进 `Asset::warnings`。
//! 像素处理只做 D5 参数直接要求的变换（`IsInverted_*` 反转、`*_GammaMode` 与光纬采样约定不一致时的
//! sRGB/线性转换），以及把独立的不透明度贴图并进基础色贴图的 alpha 通道。
//! 贴图去重键是 `包内条目名|像素变换`：同一张图被多个槽或多个材质引用时只存一份。
//!
//! 映射表（光纬 8 槽顺序与 `rayweft_material_api::CHANNELS` 一致）：
//! 0 基础色 ← `Diffuse Map`；1 法线 ← `Normal Map One`；2 粗糙度(G) ← `Roughness Map`；
//! 3 金属度(B) ← `MetallicMap`；4 自发光 ← `EmissiveMask`；5 AO(R) ← `AOMap`；
//! 7 高光(R) ← `SpecularMap`；高度图单独走 `Material::height_map` ← `Height Map`。
//! 6 号槽（透射）没有对应的 D5 贴图：D5 的玻璃由 `Refraction`/`ThinGlassEnable`/`EnableCaustics`
//! 标量标识，映射成 `transmission = 1`、`ior = Refraction`、`thin = ThinGlassEnable`。
//! D5 的 `Height Ratio` 是相对量而不是米制峰谷幅度，所以高度图保留、置换幅度不猜（`height` 保持 0）。

mod mapping;
mod params;
mod texture;

pub use texture::{Gamma, Ops, composite, locate, pixel_ops, texture};

#[cfg(test)]
mod tests;

use crate::{Archive, Asset, Material};
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

/// 单个 D5 材质对象（含 `matInfo`；D5A 的 `materialData`、D5M 的 `material.json`）→ 光纬材质。
///
/// `base` 是这份 JSON 在包内的全路径（或空串），贴图路径相对它同级的 `textures/` 解析。
/// 缺贴图、贴图损坏、参数表不是 JSON 只写 `asset.warnings`，不中断整个包。
pub fn from_json(
    archive: &mut Archive,
    asset: &mut Asset,
    base: &str,
    value: &serde_json::Value,
) -> Result<Material> {
    let object = value.as_object().context("材质不是 JSON 对象")?;
    let name = ["title", "id"]
        .into_iter()
        .find_map(|key| object.get(key).and_then(|v| v.as_str()))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let primary = params::Params::parse(object.get("matInfo"), &name, "matInfo")
        .map_err(|error| error.context("matInfo 不是 D5 参数表"))?;
    let secondary = match params::Params::parse(object.get("matInfo2"), &name, "matInfo2") {
        Ok(params) => params,
        Err(error) => {
            asset.warnings.push(format!(
                "材质「{name}」的 matInfo2 无法解析，已忽略：{error:#}"
            ));
            params::Params::empty()
        }
    };
    if !secondary.is_empty() {
        asset.warnings.push(format!(
            "材质「{name}」另有第二个参数集 matInfo2（地形草等分层材质）：光纬材质只有一层，已用主参数集，次参数集只补缺失的槽位"
        ));
    }
    Ok(mapping::material(
        archive, asset, base, name, &primary, &secondary,
    ))
}

/// 读独立材质包（D5M）：包内 `material.json` 的一个材质，不带几何。
///
/// 不是 D5 材质对象的 JSON（没有 `matInfo`）或 `matInfo` 损坏时直接报错，不产出一个空白材质。
pub fn load(path: &Path) -> Result<Asset> {
    let mut archive = Archive::open(path)?;
    let entry = material_entry(&archive)?;
    let bytes = archive.read(&entry)?;
    let value: serde_json::Value = serde_json::from_str(&crate::text(&bytes)?)
        .with_context(|| format!("{entry} 不是 JSON"))?;
    let object = value
        .as_object()
        .with_context(|| format!("{entry} 不是 D5 材质对象"))?;
    ensure!(
        object.get("matInfo").is_some_and(|v| !v.is_null()),
        "{entry} 不是 D5 材质：缺少 matInfo"
    );
    let params = params::Params::parse(object.get("matInfo"), &entry, "matInfo")
        .map_err(|error| error.context("material.json 的 matInfo 无法解析"))?;
    ensure!(!params.is_empty(), "{entry} 的 matInfo 是空参数表");
    let mut asset = Asset::default();
    let material = from_json(&mut archive, &mut asset, &entry, &value)?;
    asset.materials.push(material);
    Ok(asset)
}

/// D5M 的材质条目名：唯一的 `material.json`；没有时退到唯一的根级 JSON。
fn material_entry(archive: &Archive) -> Result<String> {
    let names = archive.names();
    let named: Vec<&String> = names
        .iter()
        .filter(|n| {
            n.rsplit('/')
                .next()
                .is_some_and(|b| b.eq_ignore_ascii_case("material.json"))
        })
        .collect();
    match named.as_slice() {
        [one] => return Ok((*one).clone()),
        [] => {}
        _ => bail!("包内有多个 material.json，无法确定材质"),
    }
    let root: Vec<&String> = names
        .iter()
        .filter(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".json"))
        .collect();
    match root.as_slice() {
        [one] => Ok((*one).clone()),
        [] => bail!("包内没有 material.json"),
        _ => bail!("包内没有 material.json，且有多个根级 JSON"),
    }
}
