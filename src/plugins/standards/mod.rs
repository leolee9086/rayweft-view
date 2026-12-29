//! 两种标准共享同一张材质图。暂存目录只包含本次引用的纹理，不再跨进程传递场景。
use super::*;
use openusd::{sdf, usda, usdc, usdz, vt::Value};
use std::{fmt::Write as _, fs, io::Cursor};
mod cameras;
mod clips;
pub(crate) mod display;
mod drawings;
mod environment;
mod graph;
mod input;
mod output;
pub(super) use input::{material, scene};
fn texture(path: &Path, name: &str) -> Result<Vec<u8>> {
    let root = path.parent().context("无目录")?.canonicalize()?;
    let file = root.join(name).canonicalize()?;
    ensure!(file.starts_with(&root), "贴图超出场景目录");
    Ok(fs::read(file)?)
}
fn package(
    tmp: &mut fs::File,
    layer_name: &str,
    layer: &[u8],
    images: &[std::path::PathBuf],
) -> Result<()> {
    let mut zip = usdz::ArchiveWriter::new(tmp);
    zip.add_layer(layer_name, layer)?;
    for p in images {
        zip.add_layer(
            &format!("textures/{}", p.file_name().unwrap().to_string_lossy()),
            &fs::read(p)?,
        )?;
    }
    zip.finish()?;
    Ok(())
}
pub(super) fn publish(
    export: &Export,
    looks: &[Look],
    lookup: &HashMap<usize, usize>,
    dir: &Path,
    target: &rayweft_output::Target,
    ext: &str,
) -> Result<()> {
    let parent = target.directory();
    let packed = ext == "usdz";
    if let Some(sky) = &export.environment {
        environment::save_asset(sky, dir)?;
    }
    let mut images = Vec::new();
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();
        if p.is_file() {
            images.push(p)
        }
    }
    images.sort();
    let folder = if !packed && !images.is_empty() {
        Some(
            tempfile::Builder::new()
                .prefix("textures_")
                .tempdir_in(parent)?,
        )
    } else {
        None
    };
    let resource = folder
        .as_ref()
        .and_then(|f| f.path().file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("textures");
    if let Some(f) = &folder {
        for p in &images {
            fs::rename(p, f.path().join(p.file_name().unwrap()))?;
        }
    }
    // 只有主文件发布成功，新贴图目录才能脱离临时生命周期。
    // 旧目录可能仍被别的文档引用，覆盖主文件时不动它。
    target.publish(|tmp| {
        if ext == "mtlx" {
            std::io::Write::write_all(tmp, graph::xml(&looks[0], resource)?.as_bytes())?;
        } else {
            let material_only = export.nodes.is_empty();
            let text = if material_only {
                output::material_stage(&looks[0], resource)?
            } else {
                output::stage(export, looks, lookup, resource)?
            };
            if ext == "usda" {
                std::io::Write::write_all(tmp, text.as_bytes())?;
            } else {
                let data = usda::parse(&text)?;
                let mut layer = Cursor::new(Vec::new());
                usdc::CrateWriter::write(&data, &mut layer)?;
                if packed {
                    package(
                        tmp,
                        if material_only {
                            "material.usdc"
                        } else {
                            "model.usdc"
                        },
                        layer.get_ref(),
                        &images,
                    )?;
                } else {
                    usdc::CrateWriter::write(&data, tmp)?;
                }
            }
        }
        Ok(())
    })?;
    if let Some(f) = folder {
        let _ = f.keep();
    }
    Ok(())
}
