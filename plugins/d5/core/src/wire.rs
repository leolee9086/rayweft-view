//! 进程间传输，不是存档格式。只写元数据、共享网格及未重复编码的贴图。
use crate::{Asset, Material, Node};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    env,
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

#[derive(Copy, Clone, PartialEq)]
pub enum Kind {
    Model,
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

#[derive(Serialize)]
struct Header<'a> {
    nodes: &'a [Node],
    roots: &'a [usize],
    materials: &'a [Material],
    meshes: usize,
    images: usize,
}

fn blob(out: &mut impl Write, bytes: &[u8]) -> Result<()> {
    out.write_all(&(bytes.len() as u64).to_le_bytes())?;
    out.write_all(bytes)?;
    Ok(())
}

fn write(out: &mut impl Write, kind: Kind, a: &Asset) -> Result<()> {
    ensure!(cfg!(target_endian = "little"), "不支持大端数值数组");
    let head = Header {
        nodes: &a.nodes,
        roots: &a.roots,
        materials: &a.materials,
        meshes: a.meshes.len(),
        images: a.images.len(),
    };
    match kind {
        Kind::Model => {
            ensure!(
                !a.nodes.is_empty() && !a.meshes.is_empty() && !a.roots.is_empty(),
                "包内缺少模型"
            );
            out.write_all(b"RWAS0002")?;
        }
        Kind::Material => {
            ensure!(
                a.materials.len() == 1 && a.meshes.is_empty() && a.nodes.is_empty(),
                "需要一个独立材质"
            );
            out.write_all(b"RWMT0001")?;
        }
    }
    blob(out, &serde_json::to_vec(&head)?)?;
    for mesh in &a.meshes {
        out.write_all(&u32::try_from(mesh.len())?.to_le_bytes())?;
        for p in mesh {
            let n = p.positions.len();
            ensure!(
                n == p.normals.len() && n == p.uv.len() && p.material < a.materials.len(),
                "不完整的网格或材质引用"
            );
            for count in [p.material, n, p.indices.len()] {
                out.write_all(&u32::try_from(count)?.to_le_bytes())?;
            }
            out.write_all(bytemuck::cast_slice(&p.positions))?;
            out.write_all(bytemuck::cast_slice(&p.normals))?;
            out.write_all(bytemuck::cast_slice(&p.uv))?;
            out.write_all(bytemuck::cast_slice(&p.indices))?;
        }
    }
    for img in &a.images {
        blob(out, img)?;
    }
    out.flush()?;
    Ok(())
}

/// 只消费一个输入。`--inspect` 用于本地回归，不导出用户像素或完整资产。
pub fn run(kind: Kind, load: fn(&Path) -> Result<Asset>) -> Result<()> {
    let mut args = env::args_os().skip(1);
    let command = args.next().context("缺少操作名")?;
    let inspect = command == "--inspect";
    ensure!(inspect || command == kind.name(), "不支持的操作");
    let source = args.next().context("缺少输入")?;
    let output = args.next();
    ensure!(
        inspect == output.is_none() && args.next().is_none(),
        "参数数量不符"
    );
    let a = load(Path::new(&source))?;
    for warning in a.warnings.iter().take(64) {
        eprintln!("{warning}");
    }
    if let Some(path) = output {
        let mut writer = BufWriter::with_capacity(1 << 20, File::create_new(path)?);
        write(&mut writer, kind, &a)?;
    } else {
        write(&mut std::io::sink(), kind, &a)?;
        println!(
            "{}",
            serde_json::json!({
                "nodes":a.nodes.len(), "instances":a.nodes.iter().filter(|n|n.mesh.is_some()).count(),
                "meshes":a.meshes.len(), "triangles":a.meshes.iter().flatten().map(|m|m.indices.len()/3).sum::<usize>(),
                "materials":a.materials.len(), "images":a.images.len(), "warnings":a.warnings.len(),
            })
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinct_kinds() -> Result<()> {
        let a = Asset {
            materials: vec![Material::default()],
            ..Default::default()
        };
        assert!(write(&mut Vec::new(), Kind::Model, &a).is_err());
        let mut out = Vec::new();
        write(&mut out, Kind::Material, &a)?;
        assert_eq!(&out[..8], b"RWMT0001");
        assert_eq!(
            u64::from_le_bytes(out[8..16].try_into()?) as usize,
            out.len() - 16
        );
        Ok(())
    }
}
