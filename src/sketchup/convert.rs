//! SKP → RWAS0001：场景图、实例与组件的可见性、共享几何、继承材质、颜色透明和贴图。
//! 顶层实例平铺为场景根，根矩阵只预乘到顶层节点和文件根的散面上；其余变换和顶点
//! 保持 SketchUp 的英寸、Z 轴向上。面环、三角化、法线和纹理坐标在 `faces`。

#[path = "faces.rs"]
mod faces;

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use skpwright::{Diagnostic, Entities, LayerId, METERS_PER_INCH, MaterialId, Model, Transform};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    path::Path,
};

/// 组件嵌套层数上限，与旧读取器一致。
const MAX_DEPTH: usize = 512;

/// 英寸 → 米的根缩放。
const SCALE: f32 = METERS_PER_INCH as f32;

/// 根矩阵，列主序：英寸 → 米，SketchUp 的 Z 轴向上 → Rayweft 的 Y 轴向上。
const ROOT: [f32; 16] = [
    SCALE, 0.0, 0.0, 0.0, //
    0.0, 0.0, -SCALE, 0.0, //
    0.0, SCALE, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// 单位矩阵：散面叶子和所属组合共用坐标系。
const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// 一个材质槽下的一批三角形。顶点是所属实体列表里的英寸坐标、原轴。
pub(super) struct Part {
    /// 头部 `materials` 的下标。
    pub slot: usize,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

#[derive(Serialize)]
struct Header {
    nodes: Vec<Node>,
    materials: Vec<Material>,
    images: usize,
    meshes: usize,
    /// 森林的根，父先于子；第一项总是 0。
    roots: Vec<usize>,
}

#[derive(Serialize)]
struct Node {
    name: String,
    matrix: [f32; 16],
    #[serde(skip_serializing_if = "Option::is_none")]
    mesh: Option<usize>,
    children: Vec<usize>,
}

#[derive(Serialize)]
struct Material {
    name: String,
    color: [f32; 4],
    double: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cutoff: Option<f32>,
}

/// 把模型转换成 RWAS0001 字节；`notify` 收到旧读取器的三个阶段标签。
pub fn encode(path: &Path, notify: &(dyn Fn(&'static str) + Sync)) -> Result<Vec<u8>> {
    notify("读取 SketchUp 模型");
    let model = read_model(path)?;
    notify("提取组件、材质与贴图");
    let mut encoder = Encoder::new(&model);
    encoder.scene(&root_name(path))?;
    ensure!(
        !encoder.meshes.is_empty(),
        "SKP 没有可见的三角面（空模型、仅隐藏或仅线条）"
    );
    notify("传输网格与贴图");
    encoder.finish()
}

/// 读取 SKP。个别第三方导出的旧文件（如 SketchUp 6）在最后一条记录之后还跟着几个字节：
/// skpwright 的整文件语法读完全部记录后仍以“N bytes follow the last record, at 0x…”拒绝
/// 整份文件，退回的字节扫描又读不出几何。这里只认这一种诊断：截到最后一条记录的末尾重新
/// 解析，且重试必须由整文件语法读完整份（带 `WholeFile`）才采用；其它拒绝原因原样返回，
/// 不在这里放宽。
fn read_model(path: &Path) -> Result<Model> {
    let bytes = std::fs::read(path).with_context(|| format!("无法读取 SKP：{}", path.display()))?;
    let model =
        Model::parse(&bytes).with_context(|| format!("无法读取 SKP：{}", path.display()))?;
    let Some(tail) = trailing_after_last_record(model.diagnostics(), bytes.len()) else {
        return Ok(model);
    };
    match Model::parse(&bytes[..bytes.len() - tail]) {
        Ok(trimmed)
            if trimmed
                .diagnostics()
                .iter()
                .any(|d| matches!(d, Diagnostic::WholeFile)) =>
        {
            Ok(trimmed)
        }
        _ => Ok(model),
    }
}

/// 整文件语法报告“最后一条记录之后还有 N 字节”时返回 N。诊断文本由 skpwright 给出
/// （“{N} bytes follow the last record, at {:#x}”）；只接受记录末尾正好落在文件尾的情形，
/// 别的拒绝原因一概不碰。
fn trailing_after_last_record(diagnostics: &[Diagnostic], len: usize) -> Option<usize> {
    diagnostics.iter().find_map(|d| match d {
        Diagnostic::WholeFileRefused { detail } => {
            let (count, at) = detail.split_once(" bytes follow the last record, at ")?;
            let count: usize = count.parse().ok()?;
            let at = usize::from_str_radix(at.strip_prefix("0x")?, 16).ok()?;
            (count > 0 && at.checked_add(count) == Some(len)).then_some(count)
        }
        _ => None,
    })
}

/// 文件根散面那片叶子的名字用文件名：模型本身没有可读的名称，与 Rhino 读取器一致。
fn root_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("SketchUp")
        .to_owned()
}

/// RWAS 头部用列主序 f32 矩阵；SketchUp 的变换是行主序的 3×3 加平移。
fn columns(transform: Transform) -> [f32; 16] {
    let m = transform.to_matrix();
    std::array::from_fn(|i| m[i % 4][i / 4] as f32)
}

/// 顶层实例：先应用实例自己的英寸变换，再乘根矩阵（英寸 → 米、Z 向上 → Y 向上）。
/// 结果的行是根矩阵的行乘实例矩阵：x' = s·x，y' = s·z，z' = -s·y。
fn placed(transform: Transform) -> [f32; 16] {
    let local = transform.to_matrix();
    let s = METERS_PER_INCH;
    std::array::from_fn(|i| {
        let (row, col) = (i % 4, i / 4);
        let value = match row {
            0 => s * local[0][col],
            1 => s * local[2][col],
            2 => -s * local[1][col],
            _ => local[3][col],
        };
        value as f32
    })
}

/// 图层是否显示：当前图层始终显示，其余看可见标志。实例和面共用这一条规则。
pub(super) fn layer_shown(model: &Model, layer: LayerId) -> bool {
    layer == model.active_layer() || model.layer(layer).is_none_or(|l| l.visible())
}

/// sRGB 的 8 位分量转线性 f32，与旧读取器的材质色一致。
fn linear(c: u8) -> f32 {
    let x = f64::from(c) / 255.0;
    let v = if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    };
    v as f32
}

/// 贴图是否自带 alpha 通道：PNG 的灰度+alpha、RGBA，或 tRNS 透明色。JPEG 没有。
/// skpwright 不暴露 SketchUp 的“把图像 alpha 当透明”标志，这里按图像本身判断。
fn alpha_channel(image: &[u8]) -> bool {
    if !image.starts_with(b"\x89PNG\r\n\x1a\n") {
        return false;
    }
    matches!(image.get(25).copied(), Some(4 | 6)) || image.windows(4).any(|w| w == b"tRNS")
}

/// 宿主内置纹理解码器（PNG/JPEG/WebP/DDS）按签名认领的字节，与它们的 accepts 一致。
fn host_readable(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[255, 216, 255])
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
        || bytes.starts_with(b"DDS ")
}

/// 贴图是不是 TGA：文件名带 .tga 扩展名，或没有扩展名而 TGA 头校验通过（只读头，不解码
/// 像素）。扩展名说是别的格式、头也不像 TGA 的字节不会被当成 TGA。
fn looks_like_tga(bytes: &[u8], file_name: &str) -> bool {
    match Path::new(file_name).extension().and_then(|e| e.to_str()) {
        Some(ext) => ext.eq_ignore_ascii_case("tga"),
        None => image::codecs::tga::TgaDecoder::new(std::io::Cursor::new(bytes)).is_ok(),
    }
}

/// 变成宿主解码器认识的贴图字节：已有宿主签名的原样传递；SketchUp 7 以前的 TGA 贴图
/// （宿主没有 TGA 解码器）用 image 解码后重新编码成无损 PNG。其它读不懂的字节也原样
/// 保留，由宿主照常报“无解码器接受这份纹理”，不在这里吞掉。
fn embeddable<'a>(bytes: &'a [u8], file_name: &str) -> Result<Cow<'a, [u8]>> {
    if host_readable(bytes) || !looks_like_tga(bytes, file_name) {
        return Ok(Cow::Borrowed(bytes));
    }
    use image::{ImageDecoder as _, ImageEncoder as _};
    let decoder = image::codecs::tga::TgaDecoder::new(std::io::Cursor::new(bytes))
        .context("TGA 贴图解码失败")?;
    // 先按头部尺寸核对宿主支持的范围，再分配像素，别让错误的头引发巨大分配。
    let (width, height) = decoder.dimensions();
    crate::texture::validate_size(width, height)?;
    let rgba = image::DynamicImage::from_decoder(decoder)
        .context("TGA 贴图解码失败")?
        .to_rgba8();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            image::ExtendedColorType::Rgba8,
        )
        .context("TGA 贴图转 PNG 失败")?;
    Ok(Cow::Owned(png))
}

struct Encoder<'a> {
    model: &'a Model,
    nodes: Vec<Node>,
    /// 森林的根：顶层实例和文件根的散面叶子。
    roots: Vec<usize>,
    /// 每个网格只存一份，节点用下标引用；实例再多也不复制顶点。
    meshes: Vec<Vec<Part>>,
    materials: Vec<Material>,
    /// 贴图字节：宿主认识的借用自模型，TGA 转换出的 PNG 自己持有。
    images: Vec<Cow<'a, [u8]>>,
    /// 按原始贴图字节去重；转码后的 PNG 不再当键，避免复制整份像素。
    image_at: HashMap<&'a [u8], usize>,
    /// (材质, 双面) → 材质槽。
    slots: HashMap<(Option<MaterialId>, bool), usize>,
    /// (实体列表, 继承材质) → 网格下标；`None` 表示没有可见面。
    built: HashMap<(Entities, Option<MaterialId>), Option<usize>>,
    /// 正在展开的实体列表，用来发现循环定义。
    open: HashSet<Entities>,
}

impl<'a> Encoder<'a> {
    fn new(model: &'a Model) -> Self {
        Encoder {
            model,
            nodes: Vec::new(),
            roots: Vec::new(),
            meshes: Vec::new(),
            materials: Vec::new(),
            images: Vec::new(),
            image_at: HashMap::new(),
            slots: HashMap::new(),
            built: HashMap::new(),
            open: HashSet::new(),
        }
    }

    /// 场景根：文件根的散面自成一片叶子（不包住顶层实例），顶层实例平铺为根节点。
    fn scene(&mut self, name: &str) -> Result<()> {
        if let Some(mesh) = self.mesh(Entities::Root, None)? {
            let leaf = self.nodes.len();
            self.nodes.push(Node {
                name: name.to_owned(),
                matrix: ROOT,
                mesh: Some(mesh),
                children: Vec::new(),
            });
            self.roots.push(leaf);
        }
        for node in self.instances(Entities::Root, None, 0, true)? {
            self.roots.push(node);
        }
        Ok(())
    }

    /// 可见的实例按文件顺序成为节点；隐藏的实例或图层整枝略过。
    /// `top` 时实例矩阵预乘根矩阵：顶层实例直接挂在场景根上。
    fn instances(
        &mut self,
        owner: Entities,
        inherited: Option<MaterialId>,
        depth: usize,
        top: bool,
    ) -> Result<Vec<usize>> {
        let model = self.model;
        let mut nodes = Vec::new();
        for id in model.instances(owner) {
            let Some(instance) = model.instance(id) else {
                continue;
            };
            if instance.hidden() || !layer_shown(model, instance.layer()) {
                continue;
            }
            let Some(definition) = instance.definition().and_then(|id| model.definition(id)) else {
                continue;
            };
            let name = if !instance.name().is_empty() {
                instance.name()
            } else if !definition.name().is_empty() {
                definition.name()
            } else if instance.is_group() {
                "Group"
            } else {
                "Component"
            };
            let matrix = if top {
                placed(instance.transform())
            } else {
                columns(instance.transform())
            };
            nodes.push(self.node(
                definition.entities(),
                name.to_owned(),
                matrix,
                instance.material().or(inherited),
                depth + 1,
            )?);
        }
        Ok(nodes)
    }

    /// 一个组或组件：只有散面时网格挂在自己身上；散面和子实例都有时散面拆成一个
    /// 叶子，进入组合后它仍是当前范围的直接孩子，可以单独选中。
    fn node(
        &mut self,
        owner: Entities,
        name: String,
        matrix: [f32; 16],
        inherited: Option<MaterialId>,
        depth: usize,
    ) -> Result<usize> {
        ensure!(depth <= MAX_DEPTH, "SKP 组件嵌套超过 {MAX_DEPTH} 层");
        ensure!(matrix.iter().all(|v| v.is_finite()), "SKP 变换含无效数值");
        ensure!(self.open.insert(owner), "SKP 组件定义循环引用");
        let index = self.nodes.len();
        self.nodes.push(Node {
            name,
            matrix,
            mesh: None,
            children: Vec::new(),
        });
        let mesh = self.mesh(owner, inherited)?;
        let mut children = self.instances(owner, inherited, depth, false)?;
        match mesh {
            Some(mesh) if children.is_empty() => self.nodes[index].mesh = Some(mesh),
            Some(mesh) => {
                let leaf = self.nodes.len();
                let name = self.nodes[index].name.clone();
                self.nodes.push(Node {
                    name,
                    matrix: IDENTITY,
                    mesh: Some(mesh),
                    children: Vec::new(),
                });
                children.insert(0, leaf);
            }
            None => {}
        }
        self.nodes[index].children = children;
        self.open.remove(&owner);
        Ok(index)
    }

    /// 一个实体列表的网格只建一次；同一 (列表, 继承材质) 的实例共享它。
    fn mesh(&mut self, owner: Entities, inherited: Option<MaterialId>) -> Result<Option<usize>> {
        let key = (owner, inherited);
        if let Some(&mesh) = self.built.get(&key) {
            return Ok(mesh);
        }
        let model = self.model;
        let parts = faces::build(model, owner, inherited, &mut |material, double| {
            self.slot(material, double)
        })?;
        let mesh = if parts.is_empty() {
            None
        } else {
            let index = self.meshes.len();
            self.meshes.push(parts);
            Some(index)
        };
        self.built.insert(key, mesh);
        Ok(mesh)
    }

    /// 材质槽按 (材质, 双面) 去重；`None` 是 SketchUp 的默认白材质。
    fn slot(&mut self, material: Option<MaterialId>, double: bool) -> Result<usize> {
        if let Some(&slot) = self.slots.get(&(material, double)) {
            return Ok(slot);
        }
        let entry = self.material(material, double)?;
        let slot = self.materials.len();
        self.materials.push(entry);
        self.slots.insert((material, double), slot);
        Ok(slot)
    }

    fn material(&mut self, id: Option<MaterialId>, double: bool) -> Result<Material> {
        let grey = linear(230);
        let mut out = Material {
            name: "Default".to_owned(),
            color: [grey, grey, grey, 1.0],
            double,
            image: None,
            cutoff: None,
        };
        let model = self.model;
        let Some(view) = id.and_then(|id| model.material(id)) else {
            return Ok(out);
        };
        if !view.name().is_empty() {
            out.name = view.name().to_owned();
        }
        // 不透明度按文件原值给出；颜色的 alpha 字节不是不透明度。
        let opacity = view.opacity() as f32;
        let color = view.color();
        out.color = [linear(color.r), linear(color.g), linear(color.b), opacity];
        let texture = view.texture();
        let image = texture.as_ref().map(|t| t.image()).unwrap_or_default();
        if !image.is_empty() {
            let file_name = texture.as_ref().map(|t| t.file_name()).unwrap_or_default();
            let slot = self
                .image(image, file_name)
                .with_context(|| format!("材质 {} 的贴图", out.name))?;
            if opacity >= 1.0 && alpha_channel(&self.images[slot]) {
                out.cutoff = Some(0.5);
            }
            // 贴图自带颜色，材质色只留不透明度。
            out.color = [1.0, 1.0, 1.0, opacity];
            out.image = Some(slot);
        }
        Ok(out)
    }

    /// 相同原始字节的贴图只存一份，TGA 只在第一次出现时转码。
    fn image(&mut self, bytes: &'a [u8], file_name: &str) -> Result<usize> {
        if let Some(&at) = self.image_at.get(bytes) {
            return Ok(at);
        }
        let stored = embeddable(bytes, file_name)?;
        let at = self.images.len();
        self.image_at.insert(bytes, at);
        self.images.push(stored);
        Ok(at)
    }

    /// 写成 RWAS0001：头部 JSON、网格表、贴图；写之前按宿主解码器的要求校验。
    fn finish(self) -> Result<Vec<u8>> {
        debug_assert_eq!(self.roots.first(), Some(&0), "第一个根是节点 0");
        let header = Header {
            nodes: self.nodes,
            materials: self.materials,
            images: self.images.len(),
            meshes: self.meshes.len(),
            roots: self.roots,
        };
        let json = serde_json::to_vec(&header)?;
        let mut out = Vec::with_capacity(json.len() + 64);
        out.extend_from_slice(b"RWAS0001");
        out.extend_from_slice(&(json.len() as u64).to_le_bytes());
        out.extend_from_slice(&json);
        for (at, mesh) in self.meshes.iter().enumerate() {
            out.extend_from_slice(&count(mesh.len(), "网格批次")?.to_le_bytes());
            for (i, part) in mesh.iter().enumerate() {
                let n = part.positions.len();
                ensure!(
                    n > 0 && part.normals.len() == n && part.uv.len() == n,
                    "SKP 网格 {at} 第 {i} 批顶点数量不一致"
                );
                ensure!(
                    !part.indices.is_empty() && part.indices.len() % 3 == 0,
                    "SKP 网格 {at} 第 {i} 批索引不是三角形"
                );
                ensure!(
                    part.indices.iter().all(|&index| (index as usize) < n),
                    "SKP 网格 {at} 第 {i} 批索引越界"
                );
                ensure!(
                    part.positions
                        .iter()
                        .flatten()
                        .chain(part.normals.iter().flatten())
                        .chain(part.uv.iter().flatten())
                        .all(|v| v.is_finite()),
                    "SKP 网格 {at} 第 {i} 批含无效分量"
                );
                out.extend_from_slice(&count(part.slot, "材质槽")?.to_le_bytes());
                out.extend_from_slice(&count(n, "顶点")?.to_le_bytes());
                out.extend_from_slice(&count(part.indices.len(), "索引")?.to_le_bytes());
                out.extend_from_slice(bytemuck::cast_slice(&part.positions));
                out.extend_from_slice(bytemuck::cast_slice(&part.normals));
                out.extend_from_slice(bytemuck::cast_slice(&part.uv));
                out.extend_from_slice(bytemuck::cast_slice(&part.indices));
            }
        }
        for image in &self.images {
            out.extend_from_slice(&(image.len() as u64).to_le_bytes());
            out.extend_from_slice(image);
        }
        Ok(out)
    }
}

/// RWAS 的计数都是 u32。
fn count(n: usize, what: &str) -> Result<u32> {
    u32::try_from(n).with_context(|| format!("{what}数量超出 32 位索引"))
}

#[cfg(test)]
#[path = "../../tests/unit/skp_graph.rs"]
mod tests;

#[cfg(test)]
#[path = "../../tests/unit/skp_compat.rs"]
mod compat;
