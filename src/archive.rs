//! 开放标准 I/O。跨语言临时数据只在独占工作目录中传递，文件格式由官方 SDK 实现。
use crate::{
    import::ModelFormat,
    native::Label,
    scene::{Document, Geometry, Node, Primitive},
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Entity, Resource, World};
use rayweft_material_api::{Recipe, Settings};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
#[derive(Resource, Clone)]
pub struct Contents {
    pub enabled: bool,
    pub items: Vec<(usize, String, Recipe)>,
}
#[derive(Serialize, Deserialize)]
struct Look {
    name: String,
    settings: Settings,
    maps: [Option<usize>; 8],
}
#[derive(Serialize)]
struct Object {
    name: String,
    parent: Option<usize>,
    matrix: [f32; 16],
    mesh: Option<usize>,
}
pub struct Export {
    contents: Contents,
    nodes: Vec<Object>,
    meshes: Vec<Geometry>,
}
fn runtime() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let root = exe.parent().context("程序目录")?;
    let root = if root.ends_with("deps") {
        root.parent().unwrap()
    } else {
        root
    };
    Ok(root.join("plugins/standards"))
}
fn work() -> Result<tempfile::TempDir> {
    let mut b = tempfile::Builder::new();
    b.prefix("rayweft-io-");
    match b.tempdir() {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            Ok(b.tempdir_in(runtime()?.parent().context("插件目录")?)?)
        }
        r => Ok(r?),
    }
}
fn run(dir: &Path, action: &str, path: &Path) -> Result<()> {
    let root = runtime()?;
    let mut cmd = Command::new(root.join("python.exe"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let result = cmd
        .current_dir(dir)
        .arg("-I")
        .arg("-B")
        .arg(root.join("exchange.py"))
        .arg(action)
        .arg(std::path::absolute(path)?)
        .output()
        .context("请安装配套的 OpenUSD / MaterialX 插件")?;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(())
}
impl Export {
    /// 仅复制节点和共享引用。即使保存期间切换模型，后台仍持有完整快照。
    pub fn capture(world: &mut World, contents: Contents, model: bool) -> Result<Self> {
        let mut out = Self {
            contents,
            nodes: vec![],
            meshes: vec![],
        };
        if !model {
            ensure!(out.contents.items.len() == 1, "需要一个材质");
            return Ok(out);
        }
        let mut q = world.query::<(Entity, &Node, Option<&Label>, Option<&Geometry>)>();
        let ids: HashMap<_, _> = q
            .iter(world)
            .enumerate()
            .map(|(i, (id, ..))| (id, i))
            .collect();
        let mut slots = HashMap::new();
        for (_, n, label, g) in q.iter(world) {
            let mesh = g.map(|g| {
                *slots
                    .entry(Arc::as_ptr(&g.0) as *const Primitive)
                    .or_insert_with(|| {
                        out.meshes.push(g.clone());
                        out.meshes.len() - 1
                    })
            });
            let parent = n
                .parent
                .map(|p| ids.get(&p).copied().context("无效父节点"))
                .transpose()?;
            out.nodes.push(Object {
                name: label.map(|v| v.0.to_string()).unwrap_or_default(),
                matrix: n.local.to_cols_array(),
                mesh,
                parent,
            });
        }
        ensure!(!out.meshes.is_empty(), "没有可导出的几何");
        Ok(out)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            if self.nodes.is_empty() {
                ext == "mtlx"
            } else {
                matches!(ext.as_str(), "usd" | "usdc" | "usda" | "usdz")
            },
            "请选择匹配的标准文件扩展名"
        );
        ensure!(!path.exists(), "目标已存在，请使用新文件名");
        let dir = work()?;
        let mut textures = HashMap::new();
        let mut looks = Vec::new();
        let mut lookup = HashMap::new();
        for (id, name, r) in &self.contents.items {
            crate::materials::validate(&r.settings)?;
            let mut maps = [None; 8];
            for (k, img) in r.maps.iter().enumerate() {
                if let Some(img) = img {
                    let slot = textures.len();
                    let key = Arc::as_ptr(img);
                    if let std::collections::hash_map::Entry::Vacant(e) = textures.entry(key) {
                        img.save(dir.path().join(format!("t{slot}.png")))?;
                        e.insert(slot);
                    }
                    maps[k] = Some(textures[&key]);
                }
            }
            lookup.insert(*id, looks.len());
            looks.push(Look {
                name: name.clone(),
                settings: r.settings.clone(),
                maps,
            });
        }
        let mut w = BufWriter::new(fs::File::create(dir.path().join("geometry.bin"))?);
        let mut groups = Vec::new();
        for g in &self.meshes {
            let mut parts = vec![];
            for p in g.0.iter() {
                let mat = lookup
                    .get(&p.material.unwrap_or(usize::MAX))
                    .context("缺少绑定材质")?;
                ensure!(
                    (p.normals.is_empty() || p.normals.len() == p.positions.len())
                        && (p.uv.is_empty() || p.uv.len() == p.positions.len()),
                    "几何属性数量不匹配"
                );
                parts.push([
                    *mat,
                    p.positions.len(),
                    p.indices.len(),
                    p.normals.len(),
                    p.uv.len(),
                ]);
                w.write_all(bytemuck::cast_slice(&p.positions))?;
                w.write_all(bytemuck::cast_slice(&p.indices))?;
                w.write_all(bytemuck::cast_slice(&p.normals))?;
                w.write_all(bytemuck::cast_slice(&p.uv))?;
            }
            groups.push(parts);
        }
        w.flush()?;
        fs::write(
            dir.path().join("request.json"),
            serde_json::to_vec(
                &serde_json::json!({"nodes":self.nodes,"meshes":groups,"looks":looks}),
            )?,
        )?;
        run(dir.path(), "save", path)
    }
}
fn read_looks(dir: &Path) -> Result<Contents> {
    let looks: Vec<Look> = serde_json::from_slice(&fs::read(dir.join("looks.json"))?)?;
    let mut images = HashMap::new();
    let mut items = vec![];
    for (i, l) in looks.into_iter().enumerate() {
        crate::materials::validate(&l.settings)?;
        let mut r = Recipe {
            settings: l.settings,
            ..Default::default()
        };
        for (k, slot) in l.maps.into_iter().enumerate() {
            if let Some(slot) = slot {
                if let std::collections::hash_map::Entry::Vacant(e) = images.entry(slot) {
                    e.insert(Arc::new(
                        image::open(dir.join(format!("t{slot}.png")))?.into_rgba8(),
                    ));
                }
                r.maps[k] = Some(images[&slot].clone());
            }
        }
        items.push((i, l.name, r));
    }
    Ok(Contents {
        enabled: true,
        items,
    })
}
pub fn load_material(path: &Path) -> Result<Recipe> {
    let dir = work()?;
    run(dir.path(), "material", path)?;
    Ok(read_looks(dir.path())?
        .items
        .into_iter()
        .next()
        .context("无 OpenPBR 材质")?
        .2)
}
pub struct Usd;
impl ModelFormat for Usd {
    fn extensions(&self) -> &'static [&'static str] {
        &["usd", "usdc", "usda", "usdz"]
    }
    fn open(&self, path: &Path) -> Result<Document> {
        let dir = work()?;
        run(dir.path(), "model", path)?;
        let mut doc = crate::native::decode(&fs::read(dir.path().join("scene.bin"))?)?;
        doc.world.insert_resource(read_looks(dir.path())?);
        Ok(doc)
    }
}
