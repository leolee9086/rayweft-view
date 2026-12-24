//! 原生资产通路：只有元数据使用 JSON，数值数组一次读入 ECS；不依赖渲染后端。
mod slice;
use crate::scene::{Document, Geometry, Node, Primitive};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Component, Resource, World};
use glam::Mat4;
use serde::Deserialize;
pub use slice::SliceStats;
use std::{collections::HashMap, sync::Arc};
#[derive(Deserialize)]
struct Header {
    nodes: Vec<Record>,
    materials: Vec<Material>,
    images: usize,
    meshes: usize,
}
#[derive(Deserialize)]
struct Record {
    name: String,
    matrix: [f32; 16],
    mesh: Option<usize>,
    #[serde(default)]
    children: Vec<usize>,
}
#[derive(Deserialize, Clone)]
pub(crate) struct Material {
    pub name: String,
    pub color: [f32; 4],
    pub double: bool,
    pub image: Option<usize>,
    pub cutoff: Option<f32>,
}
impl Material {
    pub(crate) fn settings(&self) -> rayweft_material_api::Settings {
        rayweft_material_api::Settings {
            base: self.color,
            metal: 0.,
            rough: 0.8,
            double: self.double,
            cutoff: self.cutoff.unwrap_or_default(),
            ..Default::default()
        }
    }
}
#[derive(Resource, Default)]
pub(crate) struct Palette(pub(crate) Arc<std::collections::BTreeMap<usize, Material>>);
#[derive(Component)]
pub(crate) struct Label(pub Arc<str>);
struct Input<'a>(&'a [u8]);
impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (v, rest) = self.0.split_at_checked(n).context("原生资产被截断")?;
        self.0 = rest;
        Ok(v)
    }
    fn count(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?) as usize)
    }
    fn blob(&mut self) -> Result<&'a [u8]> {
        let n = u64::from_le_bytes(self.take(8)?.try_into()?);
        self.take(n.try_into()?)
    }
    // 字节流可能未对齐，不把 IPC 地址直接解释为 Rust 引用。
    fn array<T: bytemuck::Pod>(&mut self, n: usize) -> Result<Vec<T>> {
        let bytes = self.take(n.checked_mul(size_of::<T>()).context("数组长度溢出")?)?;
        let mut out = Vec::with_capacity(n);
        out.resize(n, T::zeroed());
        bytemuck::cast_slice_mut(&mut out).copy_from_slice(bytes);
        Ok(out)
    }
}
/// SKP 缓存保存原始消息。解码器相冲突或被禁用时不应驱逐有效缓存。
#[derive(Debug)]
pub(crate) struct TextureError(pub usize);
impl std::fmt::Display for TextureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "原生纹理 {} 解码失败", self.0)
    }
}
pub(crate) fn decode(
    bytes: &[u8],
    textures: &crate::texture_plugins::Snapshot<'_>,
) -> Result<Document> {
    decode_with(bytes, |input, count| {
        let mut images = Vec::new();
        for i in 0..count {
            let blob = input.blob()?;
            images.push(textures.resolve(None, blob).context(TextureError(i))?);
        }
        Ok(images)
    })
}

/// USD 的材质图与文档共享同一批像素，几何仍使用相同的原生校验。
pub(crate) fn from_parts(bytes: &[u8], images: Vec<crate::texture::Texture>) -> Result<Document> {
    decode_with(bytes, |_, _| Ok(images))
}

fn decode_with(
    bytes: &[u8],
    read_images: impl FnOnce(&mut Input<'_>, usize) -> Result<Vec<crate::texture::Texture>>,
) -> Result<Document> {
    let mut input = Input(bytes);
    ensure!(
        input.take(8)? == b"RWAS0001",
        "读取器协议不匹配，请使用同版本 SKP 插件"
    );
    let h: Header = serde_json::from_slice(input.blob()?)?;
    ensure!(
        !h.nodes.is_empty() && h.meshes > 0 && h.meshes <= h.nodes.len(),
        "无效节点或网格数量"
    );
    for m in &h.materials {
        ensure!(
            m.image.is_none_or(|i| i < h.images) && m.color.iter().all(|c| c.is_finite()),
            "材质引用无效"
        );
    }
    let mut meshes = Vec::new();
    for _ in 0..h.meshes {
        let mut parts = Vec::new();
        let count = input.count()?;
        ensure!(count > 0, "空网格");
        for _ in 0..count {
            let id = input.count()?;
            let mat = h.materials.get(id).context("材质越界")?;
            let n = input.count()?;
            let ni = input.count()?;
            ensure!(n > 0 && ni > 0 && ni.is_multiple_of(3), "非法三角形批次");
            let positions = input.array::<[f32; 3]>(n)?;
            let normals = input.array::<[f32; 3]>(n)?;
            let uv = input.array::<[f32; 2]>(n)?;
            let indices = input.array::<u32>(ni)?;
            ensure!(indices.iter().all(|&i| (i as usize) < n), "顶点索引越界");
            ensure!(
                positions
                    .iter()
                    .flatten()
                    .chain(normals.iter().flatten())
                    .chain(uv.iter().flatten())
                    .all(|v| v.is_finite()),
                "无效网格分量"
            );
            parts.push(Primitive {
                positions,
                normals,
                uv,
                indices,
                color: mat.color,
                image: mat.image,
                material: Some(id),
            });
        }
        meshes.push(Geometry(parts.into()));
    }
    let images = read_images(&mut input, h.images)?;
    ensure!(images.len() == h.images, "原生资产图像数量不符");
    let images: HashMap<_, _> = images.into_iter().enumerate().collect();
    ensure!(input.0.is_empty(), "资产尾部包含意外数据");
    let mut world = World::new();
    world.insert_resource(crate::materials::Names(
        h.materials
            .iter()
            .enumerate()
            .map(|(i, m)| (i, m.name.clone()))
            .collect(),
    ));
    // 原生和 glTF 材质在 ECS 中都保留未覆盖的配方；图像沿用导入器的 Arc。
    let mut originals = crate::materials::Originals::default();
    for (id, m) in h.materials.iter().enumerate() {
        let mut r = rayweft_material_api::Recipe {
            settings: m.settings(),
            ..Default::default()
        };
        if let Some(i) = m.image {
            r.maps[0] = Some(images[&i].pixels().clone());
        }
        originals.0.insert(id, r);
    }
    world.insert_resource(originals);
    world.insert_resource(crate::append::MaterialCount(h.materials.len()));
    world.insert_resource(Palette(Arc::new(
        h.materials.into_iter().enumerate().collect(),
    )));
    // 写入端按父节点优先排列。前向引用与唯一父节点约束同时排除环和重复挂载。
    let mut parents = vec![None; h.nodes.len()];
    for (source_index, r) in h.nodes.into_iter().enumerate() {
        let (parent, base) = if source_index == 0 {
            (None, Mat4::IDENTITY)
        } else {
            let (p, g) = parents[source_index].context("孤立节点")?;
            (Some(p), g)
        };
        let local = Mat4::from_cols_array(&r.matrix);
        let global = base * local;
        ensure!(global.is_finite(), "变换溢出");
        let mut entity = world.spawn((
            Node {
                source_index,
                parent,
                local,
                global,
            },
            Label(r.name.into()),
        ));
        if let Some(mesh) = r.mesh {
            entity.insert(meshes.get(mesh).context("网格越界")?.clone());
        }
        for child in r.children {
            ensure!(
                child > source_index && child < parents.len() && parents[child].is_none(),
                "节点层级无效"
            );
            parents[child] = Some((entity.id(), global));
        }
    }
    Ok(Document {
        world,
        images,
        render_asset: None,
    })
}
/// 映射只属于构建时的文档和快照。共享几何的两个实体仍各有对象 ID。
#[derive(Clone)]
pub(crate) struct InstanceBindings {
    pub(crate) revision: u64,
    pub(crate) world: bevy_ecs::world::WorldId,
    pub(crate) objects: Arc<HashMap<bevy_ecs::entity::Entity, usize>>,
    pub(crate) ancestors: Arc<std::collections::HashSet<bevy_ecs::entity::Entity>>,
}
// 几何、世界变换、名称和可选的网格库引用共同描述快照中的一个实例。
type SnapshotInstance = (
    Geometry,
    Mat4,
    Arc<str>,
    Option<crate::mesh_library::MeshRef>,
);

// 仅在导入线程提取共享引用；后台 RT 不持有 ECS 锁，也不再打开源文件。
#[derive(Clone)]
pub struct Snapshot {
    pub(crate) bindings: InstanceBindings,
    pub(crate) materials: Arc<std::collections::BTreeMap<usize, Material>>,
    pub(crate) surfaces: HashMap<usize, rayweft_material_api::Settings>,
    pub(crate) images: HashMap<usize, crate::texture::Texture>,
    pub(crate) libraries: crate::mesh_library::Libraries,
    pub(crate) instances: Arc<[SnapshotInstance]>,
}
impl Snapshot {
    /// 绑定本次快照中的物理表面。名称只是防止材质表重排后覆盖错误对象，不推断光学参数。
    pub fn set_surface(
        &mut self,
        id: usize,
        expected: &str,
        s: rayweft_material_api::Settings,
    ) -> anyhow::Result<()> {
        let m = self.materials.get(&id).context("材质 ID 越界")?;
        ensure!(m.name == expected, "材质标识与当前场景不匹配");
        ensure!(!self.surfaces.contains_key(&id), "重复材质绑定");
        crate::materials::validate(&s)?;
        self.surfaces.insert(id, s);
        Ok(())
    }
}
pub(crate) fn ancestors(
    world: &bevy_ecs::world::World,
    leaves: impl Iterator<Item = bevy_ecs::entity::Entity>,
) -> std::collections::HashSet<bevy_ecs::entity::Entity> {
    // 快照期间只沿有渲染实例的祖先链回溯。遇到已处理分支即停止，
    // 分页与提交共用同一索引；空组不占 UI 页，仅在拓扑变化时更新。
    let mut ancestors = std::collections::HashSet::new();
    for leaf in leaves {
        let mut cursor = leaf;
        while let Some(parent) = world.get::<Node>(cursor).and_then(|n| n.parent) {
            if !ancestors.insert(parent) {
                break;
            }
            cursor = parent;
        }
    }
    ancestors
}
impl Document {
    /// 只冻结活动节点。摄影不接收撤销命令，不能把历史保留槽重新当作可见实例。
    pub fn active_snapshot(&mut self) -> Option<Snapshot> {
        self.snapshot_instances(false)
    }

    pub fn native_snapshot(&mut self) -> Option<Snapshot> {
        self.snapshot_instances(true)
    }

    fn snapshot_instances(&mut self, include_parked: bool) -> Option<Snapshot> {
        use crate::mesh_library::{Libraries, MeshRef};
        let libraries = self
            .world
            .get_resource::<Libraries>()
            .cloned()
            .unwrap_or_default();
        let materials = match self.world.get_resource::<Palette>() {
            Some(palette) => palette.0.clone(),
            None if !libraries.0.is_empty() => Default::default(),
            None => return None,
        };
        let mut objects = HashMap::new();
        let mut instances: Vec<_> = self
            .world
            .query::<(
                bevy_ecs::entity::Entity,
                &Geometry,
                &Node,
                &Label,
                Option<&MeshRef>,
            )>()
            .iter(&self.world)
            .enumerate()
            .map(|(index, (id, g, n, l, mesh))| {
                objects.insert(id, index);
                (g.clone(), n.global, l.0.clone(), mesh.copied())
            })
            .collect();
        if include_parked {
            // 追加时给被删除的几何保留槽位。恢复历史沿用原实体，不重载资产。
            use bevy_ecs::{
                entity_disabling::Disabled,
                prelude::{Entity, With},
            };
            let mut hidden = self.world.query_filtered::<(
                Entity,
                &Geometry,
                &crate::transforms::Parked,
                &Label,
                Option<&MeshRef>,
            ), With<Disabled>>();
            for (id, g, n, l, mesh) in hidden.iter(&self.world) {
                objects.insert(id, instances.len());
                instances.push((g.clone(), n.0.global, l.0.clone(), mesh.copied()));
            }
        }
        let ancestors = ancestors(&self.world, objects.keys().copied());
        Some(Snapshot {
            bindings: InstanceBindings {
                revision: 0,
                ancestors: Arc::new(ancestors),
                world: self.world.id(),
                objects: Arc::new(objects),
            },
            // 网格库自行带入完整 PBR 图。仅原生材质引用的贴图要交给 World。
            images: materials
                .values()
                .filter_map(|m| m.image)
                .filter_map(|i| self.images.get(&i).map(|t| (i, t.clone())))
                .collect(),
            materials,
            libraries,
            surfaces: HashMap::new(),
            instances: instances.into(),
        })
    }
}

#[cfg(test)]
#[path = "../tests/unit/native/mod.rs"]
mod tests;
