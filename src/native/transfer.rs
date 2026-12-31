//! 选区是自包含的森林。主线程只冻结小字段和 Arc；工作线程打包连续的顶点、索引和 RGBA。
//! 父级用包内序号表示。世界矩阵仅在选区根烘焙一次，粘贴不依赖来源文档、磁盘或渲染器。
#[cfg(test)]
#[path = "../../tests/unit/transfer.rs"]
mod tests;
use super::{Geometry, Input, Label, Material, Node, Palette, Primitive};
use crate::{
    append::MaterialCount,
    archive::Contents,
    display::Rule,
    hierarchy::{Marks, Trees},
    light_rig::transfer::{self as lamps, LightData},
    materials::{Names, Originals},
    scene::{Document, RasterData},
    texture::Texture,
    transforms::{
        self, Transforms,
        modifiers::{Layer, Stack},
    },
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Entity, World};
use glam::Mat4;
use image::RgbaImage;
use rayweft_material_api::{Recipe, Settings};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Serialize, Deserialize)]
struct Branch {
    name: String,
    parent: Option<usize>,
    pose: [f32; 16],
    mesh: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    light: Option<Box<LightData>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    modifiers: Vec<Layer>,
}

#[derive(Serialize, Deserialize)]
struct Surface {
    name: String,
    settings: Settings,
    maps: [Option<usize>; 8],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    height: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    nodes: Vec<Branch>,
    surfaces: Vec<Surface>,
    images: Vec<(u32, u32)>,
    meshes: usize,
    /// 当前显示状态的稀疏规则：选区节点下标与规则码。脱离父链的根已固化必要的继承值。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    display: Vec<(usize, i32)>,
}

/// 规则码 -> 运行态规则；只接受 crate::display 定义的有效取值。
fn decode_rule(code: i32) -> Result<Rule> {
    u8::try_from(code)
        .ok()
        .and_then(Rule::from_code)
        .context("选区显示规则无效")
}

/// 选区节点下标 -> 本批实体。
fn paste_rules(entries: &[(usize, i32)], ids: &[Entity], w: &mut World) -> Result<()> {
    let mut rules = Vec::with_capacity(entries.len());
    for &(node, code) in entries {
        let id = *ids.get(node).context("选区显示规则节点越界")?;
        rules.push((id, decode_rule(code)?));
    }
    if !rules.is_empty() {
        crate::display::paste(w, &rules)?;
    }
    Ok(())
}

pub struct Selection {
    manifest: Manifest,
    meshes: Vec<Geometry>,
    slots: HashMap<usize, usize>,
    pixels: Vec<Arc<RgbaImage>>,
}

impl Selection {
    pub fn capture(doc: &mut Document, roots: &[Entity]) -> Result<Self> {
        let w = &mut doc.world;
        ensure!(Transforms.editing_idle(w), "请先结束拖动或停止动画");
        let ids = transforms::batch_ids(w, roots)?;
        let mut order = HashMap::with_capacity(ids.len());
        let mut nodes = Vec::with_capacity(ids.len());
        let mut meshes = Vec::new();
        let mut shared = HashMap::new();
        let mut used = HashSet::new();
        let mut display = Vec::new();
        for (index, id) in ids.iter().copied().enumerate() {
            ensure!(
                !transforms::is_camera(w, id) && transforms::clips::clip(w, id).is_none(),
                "请选择物体、组合或灯光，移出选区中的相机和裁剪框后再复制"
            );
            let n = w.get::<Node>(id).context("选区已变化")?;
            let parent = n.parent.and_then(|p| order.get(&p).copied());
            let pose = if parent.is_some() { n.local } else { n.global };
            // 选区成为独立森林后根节点不再有祖先：原来靠祖先隐藏的继承值必须固化。
            let eye = crate::display::eye(w, id);
            let local = if parent.is_none() && eye.local == Rule::Inherit && !eye.visible {
                Rule::Hide
            } else {
                eye.local
            };
            if local != Rule::Inherit {
                display.push((index, i32::from(local.code())));
            }
            let mesh = if let Some(g) = w.get::<Geometry>(id) {
                ensure!(doc.render_asset.is_none(), "请先将骨骼模型转换为静态几何");
                let key = Arc::as_ptr(&g.0) as *const Primitive;
                Some(*shared.entry(key).or_insert_with(|| {
                    let slot = meshes.len();
                    used.extend(g.0.iter().filter_map(|p| p.material));
                    meshes.push(g.clone());
                    slot
                }))
            } else {
                None
            };
            order.insert(id, nodes.len());
            nodes.push(Branch {
                name: w
                    .get::<Label>(id)
                    .map(|l| l.0.to_string())
                    .unwrap_or_default(),
                parent,
                pose: pose.to_cols_array(),
                mesh,
                light: lamps::capture(w, id)?.map(Box::new),
                modifiers: w
                    .get::<Stack>(id)
                    .map(|s| s.layers().to_vec())
                    .unwrap_or_default(),
            });
        }
        let mut slots = HashMap::new();
        let mut pixels = Vec::new();
        let mut surfaces = Vec::new();
        let mut images = HashMap::new();
        if !used.is_empty() {
            let contents = Contents::from_world(w, None, Some(&used))?;
            ensure!(contents.items.len() == used.len(), "选区中有缺失的材质");
            for (slot, name, recipe) in contents.items {
                let mut store = |map: Option<Arc<RgbaImage>>| {
                    map.map(|image| {
                        *images.entry(Arc::as_ptr(&image)).or_insert_with(|| {
                            pixels.push(image);
                            pixels.len() - 1
                        })
                    })
                };
                let maps = recipe.maps.map(&mut store);
                slots.insert(slot, surfaces.len());
                surfaces.push(Surface {
                    name,
                    settings: recipe.settings,
                    maps,
                    height: store(recipe.height_map),
                });
            }
        }
        let manifest = Manifest {
            nodes,
            surfaces,
            images: pixels.iter().map(|p| p.dimensions()).collect(),
            meshes: meshes.len(),
            display,
        };
        Ok(Self {
            manifest,
            meshes,
            slots,
            pixels,
        })
    }

    /// 数值区无需文本编解码；按实际字节数一次预留，避免大场景反复扩容复制。
    pub fn encode(&self) -> Result<Vec<u8>> {
        let meta = serde_json::to_vec(&self.manifest)?;
        let arrays = self.meshes.iter().flat_map(|m| m.0.iter()).map(|p| {
            20 + p.positions.len() * 12
                + p.normals.len() * 12
                + p.uv.len() * 8
                + p.indices.len() * 4
        });
        let size = arrays
            .chain(self.pixels.iter().map(|p| p.as_raw().len()))
            .try_fold(8 + meta.len() + 4 * self.meshes.len(), usize::checked_add)
            .context("选区过大")?;
        let mut out = Vec::new();
        out.try_reserve_exact(size)?;
        out.extend_from_slice(&(meta.len() as u64).to_le_bytes());
        out.extend_from_slice(&meta);
        for image in &self.pixels {
            out.extend_from_slice(image.as_raw());
        }
        for g in &self.meshes {
            out.extend_from_slice(&u32::try_from(g.0.len())?.to_le_bytes());
            for p in g.0.iter() {
                let material = p
                    .material
                    .and_then(|i| self.slots.get(&i))
                    .context("缺少绑定材质")?;
                for n in [
                    *material,
                    p.positions.len(),
                    p.normals.len(),
                    p.uv.len(),
                    p.indices.len(),
                ] {
                    out.extend_from_slice(&u32::try_from(n)?.to_le_bytes());
                }
                out.extend_from_slice(bytemuck::cast_slice(&p.positions));
                out.extend_from_slice(bytemuck::cast_slice(&p.normals));
                out.extend_from_slice(bytemuck::cast_slice(&p.uv));
                out.extend_from_slice(bytemuck::cast_slice(&p.indices));
            }
        }
        Ok(out)
    }
}

/// 只按已取到的字节构造数组；外部剪贴板的数量字段不能直接控制分配。
fn mesh(input: &mut Input<'_>, materials: &[Material]) -> Result<Geometry> {
    let mut parts = Vec::new();
    let count = input.count()?;
    ensure!(count > 0, "空网格");
    for _ in 0..count {
        let slot = input.count()?;
        let mat = materials.get(slot).context("材质越界")?;
        let n = input.count()?;
        let normals = input.count()?;
        let uv = input.count()?;
        let ni = input.count()?;
        ensure!(
            n > 0
                && (normals == 0 || normals == n)
                && (uv == 0 || uv == n)
                && ni > 0
                && ni.is_multiple_of(3),
            "剪贴板网格属性长度无效"
        );
        let positions = input.array::<[f32; 3]>(n)?;
        let normals = input.array::<[f32; 3]>(normals)?;
        let uv = input.array::<[f32; 2]>(uv)?;
        let indices = input.array::<u32>(ni)?;
        ensure!(indices.iter().all(|&i| (i as usize) < n), "顶点索引越界");
        ensure!(
            positions
                .iter()
                .flatten()
                .chain(normals.iter().flatten())
                .chain(uv.iter().flatten())
                .all(|v| v.is_finite()),
            "网格分量无效"
        );
        let mut primitive = Primitive {
            positions,
            normals,
            uv,
            indices,
            image: mat.image,
            color: mat.color,
            material: Some(slot),
        };
        native_attributes(&mut primitive)?;
        parts.push(primitive);
    }
    Ok(Geometry(parts.into()))
}

/// glTF 允许省略法线和 UV；原生光追要求逐顶点齐全。缺法线按 glTF 的平面着色
/// 语义拆分共用角点，避免在硬边上平均。仅在工作线程转换该网格一次。
fn native_attributes(p: &mut Primitive) -> Result<()> {
    if p.normals.is_empty() {
        let n = u32::try_from(p.indices.len())?;
        let positions: Vec<_> = p.indices.iter().map(|&i| p.positions[i as usize]).collect();
        if !p.uv.is_empty() {
            p.uv = p.indices.iter().map(|&i| p.uv[i as usize]).collect();
        }
        p.positions = positions;
        p.indices = (0..n).collect();
        p.normals.reserve_exact(n as usize);
        for triangle in p.positions.as_chunks::<3>().0 {
            let [a, b, c] = triangle.map(|v| glam::Vec3::from(v).as_dvec3());
            let face = (b - a).cross(c - a).normalize_or_zero().as_vec3();
            p.normals.extend([face.to_array(); 3]);
        }
    }
    if p.uv.is_empty() {
        p.uv.resize(p.positions.len(), [0.; 2]);
    }
    Ok(())
}

/// 模板在首次成功粘贴后只持有已经重映射到目标文档的共享几何。重复粘贴
/// 只创建节点、灯具和独立变换；保留冻结时的矩阵，而非读取已移动的首份副本。
pub struct Template {
    world: bevy_ecs::world::WorldId,
    first: Vec<Entity>,
    roots: usize,
    nodes: Arc<[Branch]>,
    geometry: Vec<Geometry>,
    // 粘贴时的显示规则随模板保留：重复粘贴的每个副本都获得相同局部规则。
    rules: Vec<(usize, i32)>,
}

pub struct Prepared {
    pub document: Document,
    pub raster: Option<RasterData>,
    ids: Vec<Entity>,
    nodes: Arc<[Branch]>,
    rules: Vec<(usize, i32)>,
}

fn instantiate(w: &mut World, nodes: &[Branch], geometry: &[Geometry]) -> Result<Vec<Entity>> {
    let mut ids = Vec::with_capacity(nodes.len());
    for (index, n) in nodes.iter().enumerate() {
        let local = Mat4::from_cols_array(&n.pose);
        let parent = n
            .parent
            .map(|p| ids.get(p).copied().context("父节点越界"))
            .transpose()?;
        let global = match parent {
            Some(p) => w.get::<Node>(p).context("缺少父节点")?.global * local,
            None => local,
        };
        ensure!(global.is_finite(), "节点变换溢出");
        let mut entity = w.spawn((
            Node {
                source_index: index,
                parent,
                local,
                global,
            },
            Label(n.name.as_str().into()),
        ));
        if let Some(i) = n.mesh {
            entity.insert(geometry.get(i).context("网格编号越界")?.clone());
        }
        if !n.modifiers.is_empty() {
            entity.insert(Stack::from_layers(n.modifiers.clone()));
        }
        let id = entity.id();
        ids.push(id);
        if let Some(light) = n.light.as_deref() {
            crate::trace::light_frame(global)?;
            light.clone().install(w, id)?;
        }
    }
    Ok(ids)
}

impl Prepared {
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut input = Input(bytes);
        let m: Manifest = serde_json::from_slice(input.blob()?)?;
        ensure!(
            !m.nodes.is_empty() && m.meshes <= m.nodes.len(),
            "剪贴板场景为空或损坏"
        );
        let roots = m.nodes.iter().take_while(|n| n.parent.is_none()).count();
        ensure!(
            roots > 0 && m.nodes[roots..].iter().all(|n| n.parent.is_some()),
            "选区根顺序错误"
        );
        let mut next = 0;
        for slot in m.nodes.iter().filter_map(|n| n.mesh) {
            ensure!(slot <= next, "网格编号不连续");
            next += usize::from(slot == next);
        }
        ensure!(next == m.meshes, "网格数量与选区不一致");
        let mut images = HashMap::new();
        for (i, (width, height)) in m.images.into_iter().enumerate() {
            crate::texture::validate_size(width, height)?;
            let data = input.take((width as usize) * (height as usize) * 4)?;
            let image =
                RgbaImage::from_raw(width, height, data.to_vec()).context("像素长度无效")?;
            images.insert(i, Texture::new(image)?);
        }
        let mut materials = Vec::new();
        let mut originals = Originals::default();
        let mut contents = Contents {
            enabled: true,
            items: Vec::new(),
        };
        let mut names = Names::default();
        for (i, surface) in m.surfaces.into_iter().enumerate() {
            let mut recipe = Recipe {
                settings: surface.settings,
                ..Default::default()
            };
            for (map, slot) in recipe
                .maps
                .iter_mut()
                .chain([&mut recipe.height_map])
                .zip(surface.maps.into_iter().chain([surface.height]))
            {
                if let Some(k) = slot {
                    *map = Some(images.get(&k).context("贴图越界")?.pixels().clone());
                }
            }
            let s = &recipe.settings;
            materials.push(Material {
                name: surface.name.clone(),
                color: s.base,
                double: s.double,
                image: surface.maps[0],
                cutoff: Some(s.cutoff),
            });
            names.0.insert(i, surface.name.clone());
            originals.0.insert(i, recipe.clone());
            contents.items.push((i, surface.name, recipe));
        }
        let geometry = (0..m.meshes)
            .map(|_| mesh(&mut input, &materials))
            .collect::<Result<Vec<_>>>()?;
        ensure!(input.0.is_empty(), "剪贴板包含多余数据");
        let display = m.display;
        let mut world = World::new();
        let ids = instantiate(&mut world, &m.nodes, &geometry)?;
        // 独立文档的默认显示状态承接这些规则；追加时改由 append_pasted + paste 并入目标当前状态。
        paste_rules(&display, &ids, &mut world)?;
        world.insert_resource(MaterialCount(materials.len()));
        world.insert_resource(Palette(Arc::new(
            materials.into_iter().enumerate().collect(),
        )));
        world.insert_resource(names);
        world.insert_resource(originals);
        if !contents.items.is_empty() {
            world.insert_resource(contents);
        }
        let mut document = Document {
            world,
            images,
            render_asset: None,
        };
        let raster = (!geometry.is_empty())
            .then(|| document.extract())
            .transpose()?;
        Ok(Self {
            document,
            raster,
            ids,
            nodes: m.nodes.into(),
            rules: display,
        })
    }
}

/// 重放只接受同一个 World。缓存里的编号是首批实例的编号，即使这些实例
/// 已被移动、撤销或再次删除，也不以它们当前的组件作为粘贴来源。
impl Template {
    pub fn repeat(
        &self,
        doc: &mut Document,
        sync: impl FnOnce(&mut World, &[Entity]) -> Result<()>,
    ) -> Result<HashMap<Entity, Entity>> {
        ensure!(self.world == doc.world.id(), "粘贴目标已切换");
        ensure!(Transforms.editing_idle(&doc.world), "请先结束编辑");
        // nodes 已通过整包解码，且仅引用此模板持有的不可变几何。
        let ids = instantiate(&mut doc.world, &self.nodes, &self.geometry)?;
        let keys = self
            .first
            .iter()
            .copied()
            .zip(ids.iter().copied())
            .collect();
        commit(&mut doc.world, ids.clone(), self.roots, sync)?;
        // 只在提交成功后并入规则；渲染同步失败时新实体已撤回，不留下悬空覆盖。
        paste_rules(&self.rules, &ids, &mut doc.world)?;
        Ok(keys)
    }
}

fn commit(
    w: &mut World,
    ids: Vec<Entity>,
    roots: usize,
    sync: impl FnOnce(&mut World, &[Entity]) -> Result<()>,
) -> Result<()> {
    // 纯灯具直接增量挂接。若渲染器拒绝这批配光，旧选区与撤销栈都保持不变。
    if let Err(e) = sync(w, &ids) {
        for id in ids {
            w.despawn(id);
        }
        return Err(e);
    }
    Trees.select(w, ids[0])?;
    if roots > 1 {
        Trees.mark(w, Marks::Extend(ids[1..roots].to_vec()))?;
    }
    transforms::remember_paste(w, ids);
    Ok(())
}

impl Prepared {
    fn template(
        nodes: Arc<[Branch]>,
        rules: Vec<(usize, i32)>,
        w: &World,
        ids: &[Entity],
    ) -> Template {
        let roots = nodes.iter().take_while(|n| n.parent.is_none()).count();
        // 包内网格按初次出现顺序编号，在 decode 时校验。追加后才取 Arc，
        // 让 append 在唯一所有权下原地改写材质和贴图槽，不复制顶点。
        let mut geometry = Vec::new();
        for (node, &id) in nodes.iter().zip(ids) {
            if node.mesh == Some(geometry.len()) {
                geometry.push(w.get::<Geometry>(id).unwrap().clone());
            }
        }
        Template {
            world: w.id(),
            first: ids.to_vec(),
            nodes,
            roots,
            geometry,
            rules,
        }
    }

    /// 并入已有文档。返回首批实体映射供预览重键，和后续热粘贴使用的模板。
    pub fn append_to(
        self,
        doc: &mut Document,
        sync: impl FnOnce(&mut World, &[Entity]) -> Result<()>,
    ) -> Result<(Template, HashMap<Entity, Entity>)> {
        ensure!(Transforms.editing_idle(&doc.world), "请先结束编辑");
        // 粘贴不新增也不覆盖目标状态：来源显示表不整表并入，规则稍后并入当前活动状态。
        let map = doc.append_pasted(self.document)?;
        let ids: Vec<_> = self.ids.iter().map(|id| map[id]).collect();
        let template = Self::template(self.nodes, self.rules.clone(), &doc.world, &ids);
        commit(&mut doc.world, ids.clone(), template.roots, sync)?;
        paste_rules(&self.rules, &ids, &mut doc.world)?;
        Ok((template, map))
    }

    /// 空窗口直接接管已解码文档，不做二次提取或追加。
    pub fn into_document(mut self) -> Result<(Document, Template)> {
        let t = Self::template(self.nodes, self.rules, &self.document.world, &self.ids);
        commit(&mut self.document.world, self.ids, t.roots, |_, _| Ok(()))?;
        Ok((self.document, t))
    }
}
