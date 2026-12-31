//! 旧版 D5A：包内一个普通二进制 FBX 加一份 d5material.xml。
//! 节点与几何用 ufbx 的公开 API 转成共享 Asset；材质按旧版 XML 直接映射到共享的
//! Material/Settings。贴图只从包内取，不访问导出机器的盘符或本机文件系统。

use anyhow::{Context, Result, ensure};
use d5_core::material::{Gamma, Ops, composite, locate, texture as read_texture};
use d5_core::{Archive, Asset, Material, Node, Part, Settings};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const LIMIT: usize = 1 << 30;
const MAX_NODES: usize = 500_000;
const MAX_TRIANGLES: usize = 48_000_000;
/// d5material.xml 缺 DiffuseColor 时的旧版默认色（sRGB）。
const DEFAULT_DIFFUSE: &str = "#b7bbb8";
const DEFAULT_ROUGHNESS: f32 = 0.72;

pub(super) fn load(archive: &mut Archive) -> Result<Asset> {
    Builder {
        archive,
        asset: Asset::default(),
        xml: String::new(),
        fbx: String::new(),
        named: HashMap::new(),
        own: HashMap::new(),
        fallback: None,
    }
    .run()
}

struct Builder<'a> {
    archive: &'a mut Archive,
    asset: Asset,
    /// d5material.xml 的包内全路径，用来解析相对贴图。
    xml: String,
    /// FBX 的包内全路径，FBX 自带贴图按它解析。
    fbx: String,
    /// 小写材质名 → asset.materials 下标。
    named: HashMap<String, usize>,
    /// d5material.xml 未定义的 FBX 自带材质，按 ufbx 元素缓存。
    own: HashMap<u32, usize>,
    fallback: Option<usize>,
}

impl Builder<'_> {
    fn run(mut self) -> Result<Asset> {
        self.fbx = self.pick_fbx()?;
        if let Some(xml) = self.pick_xml() {
            self.xml = xml.clone();
            self.load_xml(&xml)?;
        } else {
            self.asset
                .warnings
                .push("包内没有 d5material.xml，改用 FBX 自带材质参数".into());
        }
        let bytes = self
            .archive
            .read(&self.fbx)
            .with_context(|| format!("读取 {}", self.fbx))?;
        let scene = parse_fbx(&bytes)?;
        drop(bytes);
        self.scene(&scene)?;
        ensure!(
            !self.asset.meshes.is_empty(),
            "旧版 FBX 中没有可显示的静态网格"
        );
        Ok(self.asset)
    }

    fn pick_fbx(&mut self) -> Result<String> {
        let names: Vec<String> = self
            .archive
            .names()
            .iter()
            .filter(|n| n.to_lowercase().ends_with(".fbx"))
            .cloned()
            .collect();
        let first = names.first().context("旧版包内没有 FBX 模型")?.clone();
        if names.len() > 1 {
            self.asset
                .warnings
                .push(format!("容器包含 {} 个 FBX，仅加载第一个", names.len()));
        }
        Ok(first)
    }

    fn pick_xml(&mut self) -> Option<String> {
        let names = self.archive.names();
        let candidates: Vec<&String> = names
            .iter()
            .filter(|n| {
                n.rsplit('/')
                    .next()
                    .is_some_and(|b| b.eq_ignore_ascii_case("d5material.xml"))
            })
            .collect();
        let dir = |name: &str| name.rsplit_once('/').map(|(d, _)| d.to_owned());
        let fbx_dir = dir(&self.fbx);
        let pick = candidates
            .iter()
            .find(|n| dir(n) == fbx_dir)
            .or_else(|| candidates.first())?
            .to_string();
        if candidates.len() > 1 {
            self.asset
                .warnings
                .push(format!("包内有多份 d5material.xml，使用 {pick}"));
        }
        Some(pick)
    }

    fn load_xml(&mut self, entry: &str) -> Result<()> {
        let raw = self
            .archive
            .read(entry)
            .with_context(|| format!("读取 {entry}"))?;
        let text = d5_core::text(&raw).with_context(|| format!("解码 {entry}"))?;
        let doc = roxmltree::Document::parse(&text).with_context(|| format!("解析 {entry}"))?;
        let mut count = 0usize;
        for node in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "Material")
        {
            let Some(x) = xml_material(node) else {
                continue;
            };
            let index = self.asset.materials.len();
            let material = self.xml_material(&x);
            self.asset.materials.push(material);
            self.named.entry(x.name.to_lowercase()).or_insert(index);
            count += 1;
        }
        if count == 0 {
            self.asset
                .warnings
                .push(format!("{entry} 中没有可用的材质"));
        }
        Ok(())
    }

    fn xml_material(&mut self, x: &XmlMaterial) -> Material {
        let mut s = Settings::default();
        let rgb = x.diffuse.unwrap_or([0.5; 3]);
        s.base = [rgb[0], rgb[1], rgb[2], x.opacity.clamp(0.0, 1.0)];
        s.rough = x.roughness.clamp(0.0, 1.0);
        s.metal = x.metallic.clamp(0.0, 1.0);
        s.spec = x.specular.clamp(0.0, 1.0);
        if x.ior > 0.0 {
            s.ior = x.ior;
        }
        s.emission = x.emissive;
        s.intensity = x.emissive_strength.max(0.0);
        if x.solid_glass {
            s.transmission = 1.0;
            s.thin = false;
        }
        let mut maps = [None; 8];
        let mut height_map = None;
        // 基础色：独立透明度贴图并进基础色贴图的 alpha 通道（与 D5 JSON 材质同一套共享处理），
        // 绝不当成底色；连续透明靠 alpha，不设裁切阈值。
        let what = format!("材质「{}」的基础色贴图", x.name);
        maps[0] = match (x.diffuse_texture.as_ref(), x.opacity_texture.as_ref()) {
            (None, None) => None,
            (Some(diffuse), None) => self.tex(diffuse, &what),
            (Some(diffuse), Some(mask))
                if locate(self.archive, &self.xml, &diffuse.filepath)
                    == locate(self.archive, &self.xml, &mask.filepath) =>
            {
                // 同一张 RGBA 图：它自己的 alpha 就是不透明度。
                self.tex(diffuse, &what)
            }
            (diffuse, Some(mask)) => composite(
                self.archive,
                &mut self.asset,
                &self.xml,
                diffuse.map(|d| d.filepath.as_str()),
                &mask.filepath,
                &what,
                diffuse.map(XmlTexture::ops).unwrap_or_default(),
                mask.ops(),
            ),
        };
        if x.opacity_texture.is_some() {
            // 负阈值表示连续 alpha（光纬约定），不是裁切。
            s.cutoff = -1.0;
        }
        if let Some(bump) = x.bump_texture.as_ref() {
            if x.height_bump {
                // HEIGHT_MAP 是置换高度图，不是切线空间 RGB 法线，绝不塞进法线槽。
                height_map = self.tex(bump, &format!("材质「{}」的高度贴图", x.name));
                if height_map.is_some() {
                    s.height_map = true;
                    // 旧版 XML 只有相对 BumpAmount，没有米制峰谷幅度：置换保持关闭并诊断。
                    self.asset.warnings.push(format!(
                        "材质「{}」的 BumpTexture 是 HEIGHT_MAP 高度贴图，旧版 XML 只有相对 BumpAmount，没有米制峰谷幅度，置换保持关闭",
                        x.name
                    ));
                }
            } else {
                maps[1] = self.tex(bump, &format!("材质「{}」的法线贴图", x.name));
            }
        }
        if let Some(rough) = x.roughness_texture.as_ref() {
            maps[2] = self.tex(rough, &format!("材质「{}」的粗糙度贴图", x.name));
        }
        if let Some(emissive) = x.emissive_texture.as_ref() {
            maps[4] = self.tex(emissive, &format!("材质「{}」的自发光贴图", x.name));
        }
        Material {
            name: x.name.clone(),
            settings: s,
            maps,
            height_map,
        }
    }

    /// 共享纹理助手读取、校验并按“条目名|像素变换”去重；受保护载荷只报告不加载。
    fn tex(&mut self, source: &XmlTexture, what: &str) -> Option<usize> {
        let index = read_texture(
            self.archive,
            &mut self.asset,
            &self.xml,
            &source.filepath,
            what,
            source.ops(),
        );
        if index.is_none()
            && let Some(entry) = locate(self.archive, &self.xml, &source.filepath)
            && let Ok(bytes) = self.archive.read(&entry)
            && bytes.starts_with(b"All those moments")
        {
            self.asset.warnings.push(format!(
                "{what}「{}」是受保护载荷，仅报告不加载",
                source.filepath
            ));
        }
        index
    }

    fn scene(&mut self, scene: &ufbx::Scene) -> Result<()> {
        let root = scene
            .nodes
            .iter()
            .find(|n| n.is_root)
            .context("FBX 没有根节点")?;
        let mut order: Vec<&ufbx::Node> = Vec::new();
        for child in root.children.iter() {
            collect(child, &mut order, 0)?;
        }
        let rows: HashMap<u32, usize> = order
            .iter()
            .enumerate()
            .map(|(row, n)| (n.element.typed_id, row))
            .collect();
        let mut shared: HashMap<(u32, [u64; 16], Vec<usize>), usize> = HashMap::new();
        let mut total = 0usize;
        let mut scratch = Vec::new();
        let mut nodes = Vec::with_capacity(order.len());
        for &node in &order {
            let local = if node.parent.as_ref().is_some_and(|p| p.is_root) {
                &node.node_to_world
            } else {
                &node.node_to_parent
            };
            let matrix = columns(local).map(|v| v as f32);
            ensure!(matrix.iter().all(|v| v.is_finite()), "FBX 节点变换超出范围");
            let mut out = Node {
                name: node.element.name.as_ref().to_owned(),
                matrix,
                mesh: None,
                children: node
                    .children
                    .iter()
                    .map(|c| rows[&c.element.typed_id])
                    .collect(),
            };
            if let Some(mesh) = node.mesh.as_ref()
                && mesh.num_triangles > 0
            {
                let mut used = BTreeSet::new();
                for (i, face) in mesh.faces.iter().enumerate() {
                    if face.num_indices >= 3 {
                        used.insert(mesh.face_material.get(i).copied().unwrap_or(0));
                    }
                }
                let max = used.iter().copied().max().unwrap_or(0) as usize;
                let mut slots = vec![usize::MAX; max + 1];
                for slot in &used {
                    slots[*slot as usize] = self.slot(node, mesh, *slot as usize);
                }
                let key = (
                    mesh.element.typed_id,
                    columns(&node.geometry_to_node).map(f64::to_bits),
                    slots.clone(),
                );
                out.mesh = match shared.get(&key).copied() {
                    Some(id) => Some(id),
                    None => {
                        let parts = self.parts(node, mesh, &slots, &mut total, &mut scratch)?;
                        if parts.is_empty() {
                            None
                        } else {
                            let id = self.asset.meshes.len();
                            self.asset.meshes.push(parts);
                            shared.insert(key, id);
                            Some(id)
                        }
                    }
                };
            }
            nodes.push(out);
        }
        self.asset.roots = root
            .children
            .iter()
            .map(|c| rows[&c.element.typed_id])
            .collect();
        self.asset.nodes = nodes;
        Ok(())
    }

    fn slot(&mut self, node: &ufbx::Node, mesh: &ufbx::Mesh, slot: usize) -> usize {
        match node
            .materials
            .get(slot)
            .or_else(|| mesh.materials.get(slot))
        {
            Some(m) => self.material(m),
            None => self.fallback(),
        }
    }

    fn material(&mut self, m: &ufbx::Material) -> usize {
        let key = m.element.name.trim().to_lowercase();
        if let Some(&id) = self.named.get(&key) {
            return id;
        }
        if let Some(&id) = self.own.get(&m.element.typed_id) {
            return id;
        }
        let built = self.own_material(m);
        let id = self.asset.materials.len();
        self.asset.materials.push(built);
        self.own.insert(m.element.typed_id, id);
        self.asset.warnings.push(format!(
            "FBX 材质“{}”未在 d5material.xml 中定义，使用 FBX 自带参数",
            m.element.name.trim()
        ));
        id
    }

    fn fallback(&mut self) -> usize {
        if let Some(id) = self.fallback {
            return id;
        }
        let id = self.asset.materials.len();
        self.asset.materials.push(Material::default());
        self.fallback = Some(id);
        id
    }

    /// d5material.xml 没定义的 FBX 材质：只用 FBX 自带的开放 PBR 参数。
    fn own_material(&mut self, m: &ufbx::Material) -> Material {
        let mut s = Settings::default();
        let base = if m.pbr.base_color.has_value {
            &m.pbr.base_color
        } else {
            &m.fbx.diffuse_color
        };
        if base.has_value {
            let v = base.value_vec4;
            s.base = [v.x as f32, v.y as f32, v.z as f32, 1.0];
        }
        if m.pbr.opacity.has_value {
            s.base[3] = (m.pbr.opacity.value_vec4.x as f32).clamp(0.0, 1.0);
        }
        if m.pbr.metalness.has_value {
            s.metal = (m.pbr.metalness.value_vec4.x as f32).clamp(0.0, 1.0);
        }
        if m.pbr.roughness.has_value {
            s.rough = (m.pbr.roughness.value_vec4.x as f32).clamp(0.0, 1.0);
        }
        let diffuse = if m.pbr.base_color.texture.is_some() {
            &m.pbr.base_color
        } else {
            &m.fbx.diffuse_color
        };
        let name = m.element.name.trim().to_owned();
        let mut maps = [None; 8];
        maps[0] = self.map(diffuse, &format!("FBX 材质「{name}」的基础色贴图"));
        maps[1] = self.map(&m.pbr.normal_map, &format!("FBX 材质「{name}」的法线贴图"));
        Material {
            name,
            settings: s,
            maps,
            height_map: None,
        }
    }

    fn map(&mut self, map: &ufbx::MaterialMap, what: &str) -> Option<usize> {
        let tex = map.texture.as_ref()?;
        if !tex.content.is_empty() {
            // FBX 内嵌贴图：字节来自 FBX 自己，按共享去重键约定登记（通道原样）。
            let key = format!("fbx#{}|-", tex.element.typed_id);
            if let Some(&id) = self.asset.cache.get(&key) {
                return Some(id);
            }
            let bytes = tex.content.to_vec();
            if image::guess_format(&bytes).is_err() {
                self.asset
                    .warnings
                    .push(format!("{what}的内嵌贴图不是可识别的图片"));
                return None;
            }
            let id = self.asset.images.len();
            self.asset.images.push(bytes);
            self.asset.cache.insert(key, id);
            return Some(id);
        }
        let name: &str = if tex.relative_filename.is_empty() {
            tex.filename.as_ref()
        } else {
            tex.relative_filename.as_ref()
        };
        read_texture(
            self.archive,
            &mut self.asset,
            &self.fbx,
            name,
            what,
            Ops::default(),
        )
    }

    fn parts(
        &mut self,
        node: &ufbx::Node,
        mesh: &ufbx::Mesh,
        slots: &[usize],
        total: &mut usize,
        scratch: &mut Vec<u32>,
    ) -> Result<Vec<Part>> {
        // GeometricTranslation 等偏移只属于网格，不作用于节点下面的子模型。
        let matrix = &node.geometry_to_node;
        let normal = ufbx::matrix_for_normals(matrix);
        let flip = ufbx::matrix_determinant(matrix) < 0.0;
        let mut groups = BTreeMap::<u32, Vec<u32>>::new();
        for (i, face) in mesh.faces.iter().enumerate() {
            if face.num_indices < 3 {
                continue;
            }
            *total += (face.num_indices as usize - 2) * 3;
            ensure!(*total <= MAX_TRIANGLES, "FBX 三角形超出预算");
            scratch.resize((face.num_indices as usize - 2) * 3, 0);
            let count = ufbx::triangulate_face(scratch, mesh, *face) as usize;
            let group = groups
                .entry(mesh.face_material.get(i).copied().unwrap_or(0))
                .or_default();
            for tri in scratch[..count * 3].as_chunks::<3>().0 {
                let mut t = *tri;
                if flip {
                    t.swap(1, 2);
                }
                group.extend(t);
            }
        }
        let mut parts = Vec::new();
        for (slot, mut indices) in groups {
            if indices.is_empty() {
                continue;
            }
            let mut positions = Vec::new();
            let mut normals = Vec::new();
            let mut uv = Vec::new();
            let mut corners = HashMap::new();
            // 角点而非位置索引决定顶点，保留 UV 接缝与硬边。
            for index in &mut indices {
                let i = *index as usize;
                *index = *corners.entry(*index).or_insert_with(|| {
                    let p = ufbx::transform_position(matrix, mesh.vertex_position[i]);
                    positions.push([p.x as f32, p.y as f32, p.z as f32]);
                    let n = ufbx::transform_direction(&normal, mesh.vertex_normal[i]);
                    normals.push(
                        glam::vec3(n.x as f32, n.y as f32, n.z as f32)
                            .normalize_or_zero()
                            .to_array(),
                    );
                    // FBX 的 UV 原点在左下，共享 Asset 用顶左（glTF 约定）。
                    uv.push(if mesh.vertex_uv.exists {
                        let t = mesh.vertex_uv[i];
                        [t.x as f32, 1.0 - t.y as f32]
                    } else {
                        [0.0, 0.0]
                    });
                    (positions.len() - 1) as u32
                });
            }
            parts.push(Part {
                material: slots[slot as usize],
                positions,
                normals,
                uv,
                indices,
            });
        }
        Ok(parts)
    }
}

fn collect<'a>(node: &'a ufbx::Node, out: &mut Vec<&'a ufbx::Node>, depth: u32) -> Result<()> {
    ensure!(depth < 512, "FBX 节点层级过深");
    ensure!(out.len() < MAX_NODES, "FBX 节点超过预算");
    out.push(node);
    for child in node.children.iter() {
        collect(child, out, depth + 1)?;
    }
    Ok(())
}

fn parse_fbx(bytes: &[u8]) -> Result<ufbx::SceneRoot> {
    let mut opts = ufbx::LoadOpts {
        file_format: ufbx::FileFormat::Fbx,
        generate_missing_normals: true,
        ignore_animation: true,
        load_external_files: false,
        target_axes: ufbx::axes_right_handed_y_up(),
        target_unit_meters: 1.0,
        space_conversion: ufbx::SpaceConversion::ModifyGeometry,
        inherit_mode_handling: ufbx::InheritModeHandling::Compensate,
        node_depth_limit: 512,
        ..Default::default()
    };
    opts.temp_allocator.memory_limit = LIMIT;
    opts.result_allocator.memory_limit = 2 * LIMIT;
    ufbx::load_memory(bytes, opts).map_err(|e| anyhow::anyhow!("旧版 FBX 解析失败：{e:?}"))
}

// ufbx 的 3×4 仿射矩阵按列排列，共享 Asset 也是列主序。保留剪切、旋转和镜像。
fn columns(m: &ufbx::Matrix) -> [f64; 16] {
    [
        m.m00, m.m10, m.m20, 0.0, m.m01, m.m11, m.m21, 0.0, m.m02, m.m12, m.m22, 0.0, m.m03, m.m13,
        m.m23, 1.0,
    ]
}

/// 旧版 XML 的一张贴图：路径加 D5 自己声明的反转标记。
struct XmlTexture {
    filepath: String,
    /// `<IsInverted>`：D5 明确要求反转 RGB。
    inverted: bool,
}

impl XmlTexture {
    /// 旧版 XML 没有 GammaMode，只按 D5 的 IsInverted 反转，其余通道原样。
    fn ops(&self) -> Ops {
        Ops {
            invert: self.inverted,
            gamma: Gamma::Keep,
        }
    }
}

struct XmlMaterial {
    name: String,
    opacity: f32,
    diffuse: Option<[f32; 3]>,
    emissive: [f32; 3],
    emissive_strength: f32,
    roughness: f32,
    metallic: f32,
    specular: f32,
    ior: f32,
    solid_glass: bool,
    diffuse_texture: Option<XmlTexture>,
    bump_texture: Option<XmlTexture>,
    roughness_texture: Option<XmlTexture>,
    opacity_texture: Option<XmlTexture>,
    emissive_texture: Option<XmlTexture>,
    /// BumpMapType 为 HEIGHT_MAP：BumpTexture 是置换高度图而不是法线贴图。
    height_bump: bool,
}

fn xml_material(node: roxmltree::Node) -> Option<XmlMaterial> {
    let name = text(node, "Name")?;
    if name.is_empty() {
        return None;
    }
    let diffuse = color(node, "DiffuseColor").or_else(|| color_text(DEFAULT_DIFFUSE));
    let emissive = color(node, "EmissiveColor").unwrap_or([1.0; 3]);
    Some(XmlMaterial {
        name,
        opacity: number(node, "Opacity").unwrap_or(1.0),
        diffuse,
        emissive,
        emissive_strength: number(node, "EmissiveStrength").unwrap_or(0.0),
        roughness: number(node, "Roughness").unwrap_or(DEFAULT_ROUGHNESS),
        metallic: number(node, "Metallic").unwrap_or(0.0),
        specular: number(node, "Specular").unwrap_or(0.5),
        ior: number(node, "IndexOfRefraction").unwrap_or(1.5),
        solid_glass: flag(node, "IsSolidGlass"),
        diffuse_texture: texture_path(node, "DiffuseTexture"),
        bump_texture: texture_path(node, "BumpTexture"),
        roughness_texture: texture_path(node, "RoughnessTexture"),
        opacity_texture: texture_path(node, "OpacityTexture"),
        emissive_texture: texture_path(node, "EmissiveTexture"),
        height_bump: text(node, "BumpMapType")
            .is_some_and(|kind| kind.eq_ignore_ascii_case("HEIGHT_MAP")),
    })
}

fn child<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    tag: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == tag)
}

fn text(node: roxmltree::Node, tag: &str) -> Option<String> {
    let value = child(node, tag)?.text()?.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn number(node: roxmltree::Node, tag: &str) -> Option<f32> {
    text(node, tag)?.parse().ok()
}

fn flag(node: roxmltree::Node, tag: &str) -> bool {
    text(node, tag).is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

fn color(node: roxmltree::Node, tag: &str) -> Option<[f32; 3]> {
    color_text(&text(node, tag)?)
}

fn color_text(raw: &str) -> Option<[f32; 3]> {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0f32; 3];
    for (i, c) in out.iter_mut().enumerate() {
        *c = linear(u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()? as f32 / 255.0);
    }
    Some(out)
}

/// 十六进制颜色是 sRGB，共享 Settings 的 base 是线性色。
fn linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn texture_path(node: roxmltree::Node, tag: &str) -> Option<XmlTexture> {
    let texture = child(node, tag)?;
    let filepath = text(texture, "Filepath")?;
    Some(XmlTexture {
        filepath,
        inverted: flag(texture, "IsInverted"),
    })
}

#[cfg(test)]
mod tests;
