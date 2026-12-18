//! 原生资产通路：只有元数据使用 JSON，数值数组一次读入 ECS；不依赖渲染后端。
use crate::scene::{Document, Geometry, Node, Primitive};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Component, Resource, World};
use glam::Mat4;
use serde::Deserialize;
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
    pub(crate) fn settings(&self)->rayweft_material_api::Settings{
        rayweft_material_api::Settings{base:self.color,metal:0.,rough:0.8,double:self.double,cutoff:self.cutoff.unwrap_or_default(),..Default::default()}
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
    let images = images.into_iter().enumerate().collect();
    ensure!(input.0.is_empty(), "资产尾部包含意外数据");
    let mut world = World::new();
    world.insert_resource(crate::materials::Names(
        h.materials
            .iter()
            .enumerate()
            .map(|(i, m)| (i, m.name.clone()))
            .collect(),
    ));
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
// 仅在导入线程提取共享引用；后台 RT 不持有 ECS 锁，也不再打开源文件。
#[derive(Clone)]
pub struct Snapshot {
    pub(crate) bindings: InstanceBindings,
    pub(crate) materials: Arc<std::collections::BTreeMap<usize, Material>>,
    pub(crate) surfaces: HashMap<usize, rayweft_material_api::Settings>,
    pub(crate) images: HashMap<usize, crate::texture::Texture>,
    pub(crate) libraries: crate::mesh_library::Libraries,
    pub(crate) instances: Arc<
        [(
            Geometry,
            Mat4,
            Arc<str>,
            Option<crate::mesh_library::MeshRef>,
        )],
    >,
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
    pub fn native_snapshot(&mut self) -> Option<Snapshot> {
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
        let mut instances:Vec<_> = self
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
        // 追加时给被删除的几何保留槽位。恢复历史沿用原实体，不重载资产。
        use bevy_ecs::{entity_disabling::Disabled,prelude::{With,Entity}};
        let mut hidden=self.world.query_filtered::<(Entity,&Geometry,&crate::transforms::Parked,&Label,Option<&MeshRef>),With<Disabled>>();
        for (id,g,n,l,mesh) in hidden.iter(&self.world){
            objects.insert(id,instances.len());
            instances.push((g.clone(),n.0.global,l.0.clone(),mesh.copied()));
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
mod tests {
    use super::*;
    fn decode(bytes: &[u8]) -> Result<Document> {
        super::decode(
            bytes,
            &crate::texture_plugins::Catalog::discover().snapshot()?,
        )
    }
    #[test]
    #[ignore = "需要硬件光追"]
    fn photometric_receiver_motion() -> Result<()> {
        use crate::{
            camera::Orbit,
            trace::{Illumination, RigLight, Trace},
            transforms::Transforms,
        };
        use glam::Vec3;
        let header = serde_json::to_vec(&serde_json::json!({"nodes":[
                {"name":"scene","matrix":Mat4::IDENTITY.to_cols_array(),"children":[1,2,5]},
                {"name":"wall","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0},
                {"name":"fixture","matrix":Mat4::IDENTITY.to_cols_array(),"children":[3,4]},
                {"name":"shade","matrix":Mat4::from_scale_rotation_translation(Vec3::splat(0.035),glam::Quat::IDENTITY,Vec3::new(-0.5,0.4,0.4)).to_cols_array(),"mesh":0},
                {"name":"bulb","matrix":Mat4::from_scale_rotation_translation(Vec3::splat(0.02),glam::Quat::IDENTITY,Vec3::new(-0.5,0.4,0.45)).to_cols_array(),"mesh":1},
                {"name":"empty","matrix":Mat4::IDENTITY.to_cols_array()}],
                "materials":[{"name":"diffuse","double":true,"color":[0.5,0.5,0.5,1]},{"name":"bulb","double":true,"color":[1,1,1,1]}],"images":0,"meshes":2}))?;
        let mut buf = b"RWAS0001".to_vec();
        buf.extend((header.len() as u64).to_le_bytes());
        buf.extend(header);
        for material in 0..2u32 {
            buf.extend(bytemuck::cast_slice::<u32, u8>(&[1, material, 4, 6]));
            buf.extend(bytemuck::cast_slice::<f32, u8>(&[
                -2., -2., 0., 2., -2., 0., 2., 2., 0., -2., 2., 0.,
            ]));
            buf.extend(bytemuck::cast_slice::<[f32; 3], u8>(&[[0., 0., 1.]; 4]));
            buf.extend([0u8; 32]);
            buf.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2, 0, 2, 3]));
        }
        let mut doc = decode(&buf)?;
        let mut native = doc.native_snapshot().unwrap();
        native.set_surface(
            1,
            "bulb",
            rayweft_material_api::Settings {
                emission: [1., 0., 0.],
                intensity: 2.,
                double: true,
                ..Default::default()
            },
        )?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("rig.json");
        std::fs::write(
            dir.path().join("wall.ies"),
            "IESNA:LM-63-2002\nTILT=NONE\n1 1000 1 3 3 1 2 0 0 0\n1 1 10\n0 90 180\n0 90 180\n100 25 0 100 50 0 100 75 0\n",
        )?;
        std::fs::write(&path,serde_json::json!({"graph":[{"type":"PhotometricLight","profile":"wall.ies","translation":[-0.5,0,0.35],"intensity":0.01}]}).to_string())?;
        let rig = crate::light_rig::Rig::open(&path, dir.path())?;
        let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.)
            .look_at(Vec3::Z * 2., Vec3::ZERO)?
            .with_vertical_fov(53.13)?;
        let mut trace = Trace::open_lit(
            crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
            &dir.path().join("wall.skp"),
            cam,
            [128, 128],
            Some(&native),
            Illumination::Rig(Arc::new(rig), 0.),
        )?;
        trace.attach_lights(&mut doc.world)?;
        let w = &mut doc.world;
        let id = w
            .query_filtered::<bevy_ecs::entity::Entity, bevy_ecs::prelude::With<RigLight>>()
            .single(w)?;
        // 与视口命令共用保持世界位姿的挂接事务。
        let rows = trace.transform_page(w, 0)?;
        assert!(!rows.iter().any(|n| n.name.as_deref() == Some("empty")));
        let group = rows
            .iter()
            .find(|n| n.name.as_deref() == Some("fixture"))
            .unwrap();
        assert_eq!(group.kind, "group");
        trace.reparent_entity(
            &Transforms,
            w,
            &id.to_bits().to_string(),
            Some(&group.entity),
        )?;
        let children = |w: &mut bevy_ecs::world::World, trace: &Trace| -> Result<Vec<_>> {
            Ok(trace
                .transform_page(w, 0)?
                .into_iter()
                .filter(|n| n.parent.as_ref() == Some(&group.entity))
                .collect())
        };
        let before = children(w, &trace)?;
        assert_eq!(before.len(), 3);
        // 投影视野宽 2m，左右落点分别是第 32 和 96 列。
        let measure = |trace: &mut Trace| -> Result<[f32; 2]> {
            for _ in 0..24 {
                trace.core.render(1, |_, _| {});
            }
            let im = trace.snapshot()?;
            Ok([32, 96].map(|cx| {
                let mut sum = 0u32;
                for y in 56..72 {
                    for x in cx - 8..cx + 8 {
                        sum += im.get_pixel(x, y)[1] as u32;
                    }
                }
                sum as f32 / 256.
            }))
        };
        let a = measure(&mut trace)?;
        // 只滚转镜头，灯光、几何、眼点和目标点均相同；亮区应从左移至右。
        let rolled = cam.with_pose(
            cam.eye(),
            glam::Quat::from_rotation_z(std::f32::consts::PI),
            cam.distance(),
        )?;
        trace.update(rolled, [128, 128])?;
        let upside = measure(&mut trace)?;
        println!("camera roll before={a:?} after={upside:?}");
        assert!(upside[1] > upside[0] * 4. && (a[0] - upside[1]).abs() < 5.);
        trace.update(cam, [128, 128])?;
        trace.attach_camera(w, cam)?;
        let camera = trace
            .transform_page(w, 0)?
            .into_iter()
            .find(|r| r.kind == "camera")
            .unwrap();
        let mut live = cam;
        trace.edit_entity(
            &Transforms,
            w,
            &camera.entity,
            crate::transforms::PoseEdit {
                position: None,
                rotate_deg: Some([0., 0., 180.]),
                scale_by: None,
            },
        )?;
        assert!(trace.pull_camera(w, &mut live)?);
        trace.update(live, [128, 128])?;
        let image = measure(&mut trace)?;
        assert!(image[1] > 4. * image[0]);
        let ids = Transforms.undo(w)?;
        trace.sync_transforms(w, &ids)?;
        trace.pull_camera(w, &mut live)?;
        trace.reparent_entity(&Transforms, w, &camera.entity, Some(&group.entity))?;
        trace.translate_entity(&Transforms, w, &group.entity, [0.4, 0., 0.])?;
        trace.pull_camera(w, &mut live)?;
        assert!((live.eye().x - 0.4).abs() < 1e-5);
        for _ in 0..5 {
            live.pan(4., 0., 128.);
            trace.navigation(&Transforms, w, live)?;
        }
        let ids = Transforms.undo(w)?;
        trace.sync_transforms(w, &ids)?;
        trace.pull_camera(w, &mut live)?;
        assert!((live.eye().x - 0.4).abs() < 1e-5);
        for _ in 0..2 {
            let ids = Transforms.undo(w)?;
            trace.sync_transforms(w, &ids)?;
            trace.pull_camera(w, &mut live)?;
        }
        assert!(live.eye().abs_diff_eq(cam.eye(), 1e-5));
        trace.update(live, [128, 128])?;
        println!("ECS camera roll={image:?} follow + navigation undo ok");
        let selection = [group.entity.clone(), id.to_bits().to_string()];
        if std::env::var_os("RAYWEFT_MOTION_COST").is_some() {
            use std::time::Instant;
            trace.start_world_drag(&Transforms, w, &selection)?;
            let mut commit = Vec::new();
            let mut render = Vec::new();
            for i in 1..=132 {
                let x = (i % 60) as f32 / 60.;
                let start = Instant::now();
                assert_eq!(
                    trace.drag_world(&Transforms, w, [x, 0., 0.], None)?,
                    (3, false)
                );
                let submitted = start.elapsed();
                trace.core.render(1, |_, _| {});
                let _ = trace.snapshot()?;
                if i > 12 {
                    commit.push(submitted.as_micros());
                    render.push((start.elapsed() - submitted).as_micros());
                }
            }
            commit.sort_unstable();
            render.sort_unstable();
            println!(
                "motion commit_us={}/{} render_readback_us={}/{}",
                commit[60], commit[113], render[60], render[113]
            );
            trace.drag_world(&Transforms, w, [0.; 3], Some(false))?;
        }
        trace.start_world_drag(&Transforms, w, &selection)?;
        assert_eq!(
            trace.drag_world(&Transforms, w, [0.25, 0., 0.], None)?,
            (3, false)
        );
        assert_eq!(
            trace.drag_world(&Transforms, w, [0.; 3], Some(false))?,
            (3, false)
        );
        trace.start_world_drag(&Transforms, w, &selection)?;
        assert_eq!(
            trace.drag_world(&Transforms, w, [0.5, 0., 0.], None)?,
            (3, false)
        );
        let forward = trace.drag_world(&Transforms, w, [1., 0., 0.], Some(true))?;
        let moved = children(w, &trace)?;
        for old in &before {
            let new = moved.iter().find(|n| n.entity == old.entity).unwrap();
            assert_eq!(old.local_matrix, new.local_matrix);
            assert_eq!(new.world_position[0], old.world_position[0] + 1.);
        }
        let b = measure(&mut trace)?;
        let ids = Transforms.undo(w)?;
        let reverse = trace.sync_transforms(w, &ids)?;
        let restored = measure(&mut trace)?;
        println!("IES receiver A={a:?} B={b:?} undo={restored:?} commits={forward:?}/{reverse:?}");
        assert!(a[0] > a[1] + 20. && b[1] > b[0] + 20.);
        assert!((0..2).all(|i| (a[i] - restored[i]).abs() < 5.));
        assert_eq!([forward, reverse], [(3, false); 2]);
        let after = children(w, &trace)?;
        for old in before {
            assert_eq!(
                after
                    .iter()
                    .find(|n| n.entity == old.entity)
                    .unwrap()
                    .world_position,
                old.world_position
            );
        }
        // 光轴、位置保持原样；旋转半圈应交换 IES 两侧的远端响应。
        let spin = trace.edit_entity(
            &Transforms,
            w,
            &id.to_bits().to_string(),
            crate::transforms::PoseEdit {
                position: None,
                rotate_deg: Some([0., 0., 180.]),
                scale_by: Some([2., 3., 4.]),
            },
        )?;
        let rotated = measure(&mut trace)?;
        println!("IES half-turn={rotated:?} commit={spin:?}");
        assert_eq!(spin, (1, false));
        assert!(rotated[1] > a[1] + 8. && (rotated[1] - b[0]).abs() < 5.);
        assert!((rotated[0] - a[0]).abs() < 5.);
        // 撤销子灯旋转和初始重挂，确认脱离后可重做。
        for _ in 0..2 {
            let ids = Transforms.undo(w)?;
            trace.sync_transforms(w, &ids)?;
        }
        assert_eq!(children(w, &trace)?.len(), 2);
        let ids = Transforms.redo(w)?;
        assert_eq!(trace.sync_transforms(w, &ids)?, (0, false));
        assert_eq!(children(w, &trace)?.len(), 3);
        // 移走组合仅剩的两个网格，确保单独的灯具仍可支撑祖先索引。
        for row in children(w, &trace)?
            .into_iter()
            .filter(|row| row.kind == "mesh")
        {
            trace.reparent_entity(&Transforms, w, &row.entity, None)?;
        }
        let visible = |trace: &Trace, w: &mut bevy_ecs::world::World| -> Result<bool> {
            Ok(trace
                .transform_page(w, 0)?
                .iter()
                .any(|row| row.entity == group.entity))
        };
        assert!(visible(&trace, w)?);
        trace.reparent_entity(&Transforms, w, &id.to_bits().to_string(), None)?;
        assert!(!visible(&trace, w)?);
        let ids = Transforms.undo(w)?;
        trace.sync_transforms(w, &ids)?;
        assert!(visible(&trace, w)?);
        Ok(())
    }
    // 左侧斜灯板和右侧漫反射墙分区采样，避免只测到灯板本身。
    fn lamp_scene() -> Result<(Document, Snapshot, crate::camera::Orbit, crate::trace::Trace)> {
        use crate::{camera::Orbit, trace::Trace};
        let header = serde_json::to_vec(
            &serde_json::json!({"nodes":[{"name":"room","matrix":Mat4::IDENTITY.to_cols_array(),"children":[1,2]},{"name":"panel","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0},{"name":"receiver","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":1}],"materials":[{"name":"lamp","double":true,"color":[0.25,0.25,0.25,1]},{"name":"wall","double":true,"color":[0.45,0.45,0.45,1]}],"images":0,"meshes":2}),
        )?;
        let mut buf = b"RWAS0001".to_vec();
        buf.extend((header.len() as u64).to_le_bytes());
        buf.extend(header);
        for (id, x, z, end, n) in [
            (0, -1., 1., -0.4, [0.857, 0., 0.514]),
            (1, -0.4, 0., 1., [0., 0., 1.]),
        ] {
            buf.extend(bytemuck::cast_slice::<u32, u8>(&[1, id, 4, 6]));
            buf.extend(bytemuck::cast_slice::<f32, u8>(&[
                x, -1., z, end, -1., 0., end, 1., 0., x, 1., z,
            ]));
            buf.extend(bytemuck::cast_slice::<[f32; 3], u8>(&[n; 4]));
            buf.extend(bytemuck::cast_slice::<f32, u8>(&[
                0., 0., 1., 0., 1., 1., 0., 1.,
            ]));
            buf.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2, 0, 2, 3]));
        }
        let mut doc = decode(&buf)?;
        let mut native = doc.native_snapshot().unwrap();
        native.set_surface(
            0,
            "lamp",
            rayweft_material_api::Settings {
                base: [0.25, 0.25, 0.25, 1.],
                double: true,
                rough: 0.8,
                emission: [1., 0., 0.],
                intensity: 12.,
                ..Default::default()
            },
        )?;
        let mut camera = Orbit::fit(glam::Vec3::splat(-1.), glam::Vec3::ONE, 1.);
        camera.orient(0., 0.);
        let t = Trace::open_lit(
            crate::device::open(crate::device::Workload::Trace, None, |_| {})?,
            std::path::Path::new("./corner.skp"),
            camera,
            [160, 160],
            Some(&native),
            crate::trace::Illumination::UniformSky(0.),
        )?;
        Ok((doc, native, camera, t))
    }

    // 每次都读同一块接收墙。该区域没有相机直见的发射三角形。
    const WALL_X: usize = 79;

    // 按同一顺序保留 10 × 40 个线性红通道样本，便于逐像素比较相邻帧。
    fn region_red(rgb: &[f32], start: usize) -> [f32; 400] {
        std::array::from_fn(|i| rgb[3 * ((60 + i / 10) * 160 + start + i % 10)])
    }

    fn lamp_regions(rgb: &[f32]) -> [f32; 2] {
        [44, WALL_X].map(|start| region_red(rgb, start).iter().sum::<f32>() / 400.)
    }

    mod animated_emission;

    #[test]
    #[ignore = "需要硬件光追"]
    fn emission_receiver() -> Result<()> {
        use crate::{materials::Bridge, trace::Trace};
        use rayweft_material_api::{Edit, MaterialService};
        let (mut doc, native, camera, mut t) = lamp_scene()?;
        // 仅有几何灯板。读曝光前线性 HDR，避开灯板与接收墙的接缝。
        // 诊断只改变最后一次撤销的历史标志；对照两次运行保持相同帧序。
        let probe = std::env::var("RAYWEFT_EMISSION_PROBE").ok();
        let measure = |t: &mut Trace| -> Result<[f32; 2]> {
            let mut last = [0.; 2];
            let mut tail = 0.;
            let mut curve = Vec::new();
            for frame in 1..=48 {
                let reuse = t.core.light_reuse;
                if frame == 1 && probe.as_deref() == Some("one-frame") {
                    t.core.light_reuse = false;
                }
                t.core.render(1, |_, _| {});
                t.core.light_reuse = reuse;
                let checkpoint = matches!(frame, 1 | 4 | 16 | 32 | 48);
                if frame != 48 && (probe.is_none() || (!checkpoint && frame <= 32)) {
                    continue;
                }
                let rgb = t.core.read_hdr()?;
                last = lamp_regions(&rgb);
                if checkpoint {
                    curve.push(last[1]);
                }
                if frame > 32 {
                    tail += last[1];
                }
            }
            if probe.is_some() {
                println!("wall@1/4/16/32/48 {curve:?} mean33-48={:.6}", tail / 16.);
            }
            Ok(last)
        };
        let initial = measure(&mut t)?;
        let b = Bridge::default();
        b.start(1, &mut doc.world, &mut t)?;
        let mut r = b.snapshot().unwrap().entries[0].recipe.clone();
        r.settings.emission = [1., 0., 0.];
        let mut samples = vec![];
        for power in [0., 6., 12., 0.] {
            r.settings.intensity = power;
            b.execute(
                1,
                &mut doc.world,
                &mut t,
                Edit::Replace(0, Box::new(r.clone())),
            )?;
            samples.push(measure(&mut t)?);
        }
        let path = std::path::Path::new("./corner.skp");
        t.reopen_lit(
            path,
            camera,
            [160, 160],
            Some(&native),
            crate::trace::Illumination::UniformSky(0.),
        )?;
        let reopened = measure(&mut t)?;
        println!(
            "linear red [lamp,wall] initial={initial:?} dynamic 0/6/12/0={samples:?} reopened={reopened:?}"
        );
        for k in 0..2 {
            let reference = samples[2][k];
            assert!(reference > 1e-4);
            assert!(
                samples[0][k].abs() < reference * 0.01 && samples[3][k].abs() < reference * 0.01
            );
            assert!((samples[1][k] / reference - 0.5).abs() < 0.05);
            for value in [initial[k], reopened[k]] {
                assert!((value / reference - 1.).abs() < 0.08);
            }
        }
        // 单独移动灯板，墙与机位不动；沿 Y 压缩，发光面积减为四分之一。
        use crate::transforms::{PoseEdit, Transforms};
        let entity = t
            .transform_page(&mut doc.world, 0)?
            .into_iter()
            .find(|v| v.name.as_deref() == Some("panel"))
            .unwrap()
            .entity;
        let mut states = Vec::new();
        let mut references = Vec::new();
        for edit in [
            Some(PoseEdit {
                position: Some([-1., 0., 0.]),
                rotate_deg: None,
                scale_by: None,
            }),
            None,
            Some(PoseEdit {
                position: None,
                rotate_deg: None,
                scale_by: Some([1., 0.25, 1.]),
            }),
            None,
        ] {
            let status = if let Some(edit) = edit {
                t.edit_entity(&Transforms, &mut doc.world, &entity, edit)?
            } else {
                let ids = Transforms.undo(&mut doc.world)?;
                t.sync_transforms(&doc.world, &ids)?
            };
            if states.len() == 3 && probe.as_deref() == Some("reset") {
                t.core.reset_history();
            }
            if states.len() == 3
                && let Some(mode @ ("no-reuse" | "no-light" | "no-indirect")) = probe.as_deref()
            {
                println!(
                    "before: light_reuse={}, indirect_reuse={}",
                    t.core.light_reuse, t.core.indirect_reuse
                );
                if mode != "no-indirect" {
                    t.core.light_reuse = false;
                }
                if mode != "no-light" {
                    t.core.indirect_reuse = false;
                }
            }
            let live = measure(&mut t)?;
            if edit.is_some() {
                // 保留现场的连贯编辑历史；动态序列结束后才重建参考场景。
                let mut snapshot = doc.native_snapshot().unwrap();
                snapshot.surfaces = native.surfaces.clone();
                references.push(snapshot);
            }
            states.push((status, live));
        }
        println!("panel move,undo,quarter,undo: {states:?}");
        // 旧直接光历史跨越面积突变时，撤销后第 48 帧仍偏暗约 4%。
        assert!((states[3].1[1] / reopened[1] - 1.).abs() < 0.025);
        for (reference, (_, live)) in references.iter().zip(states.iter().step_by(2)) {
            t.reopen_lit(
                path,
                camera,
                [160, 160],
                Some(reference),
                crate::trace::Illumination::UniformSky(0.),
            )?;
            let fresh = measure(&mut t)?;
            println!(
                "fresh={fresh:?} wall_delta={:.3}%",
                100. * (live[1] / fresh[1] - 1.)
            );
            assert!((live[1] / fresh[1] - 1.).abs() < 0.08);
        }
        for (i, (status, live)) in states.iter().enumerate() {
            assert_eq!(*status, (1, false));
            if i % 2 == 0 {
                assert!(live[1] < reopened[1] * 0.75 && live[1] > 0.);
            } else {
                assert!((live[1] / reopened[1] - 1.).abs() < 0.08);
            }
        }
        Ok(())
    }
    fn fixture() -> Vec<u8> {
        let header=serde_json::to_vec(&serde_json::json!({"nodes":[{"name":"root","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0,"children":[1]},{"name":"child","matrix":Mat4::from_translation(glam::Vec3::X).to_cols_array(),"mesh":0}],"materials":[{"name":"m","double":true,"color":[1,1,1,1]}],"images":0,"meshes":1})).unwrap();
        let mut bytes = b"RWAS0001".to_vec();
        bytes.extend((header.len() as u64).to_le_bytes());
        bytes.extend(header);
        bytes.extend(bytemuck::cast_slice::<u32, u8>(&[1, 0, 3, 3]));
        bytes.extend(bytemuck::cast_slice::<f32, u8>(&[
            0., 0., 0., 1., 0., 0., 0., 1., 0.,
        ]));
        bytes.extend([0u8; 60]);
        bytes.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2]));
        bytes
    }
    #[test]
    fn plugin_policy_does_not_invalidate_native_cache() -> Result<()> {
        let mut bytes = fixture();
        let slot = bytes
            .windows(10)
            .position(|s| s == br#""images":0"#)
            .unwrap();
        bytes[slot + 9] = b'1';
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(1, 1).write_to(&mut png, image::ImageFormat::Png)?;
        bytes.extend((png.get_ref().len() as u64).to_le_bytes());
        bytes.extend(png.into_inner());
        let catalog = crate::texture_plugins::Catalog::from_plugins(
            inventory::iter::<crate::texture_plugins::Plugin>,
        )?;
        let old = catalog.snapshot()?;
        catalog.set_enabled("image/png", false)?;
        let err = super::decode(&bytes, &catalog.snapshot()?)
            .err()
            .context("禁用开关失效")?;
        assert!(err.is::<TextureError>() && format!("{err:#}").contains("已禁用"));
        assert!(!catalog.active("image/png"));
        assert_eq!(super::decode(&bytes, &old)?.images.len(), 1);
        assert!(catalog.active("image/png"));
        Ok(())
    }
    #[test]
    fn standard_roundtrip() -> Result<()> {
        use crate::{
            archive::{Contents, Export, Usd, load_material},
            import::ModelFormat,
        };
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let path = dir.path().join("材质.mtlx");
        let mut r = rayweft_material_api::Recipe::default();
        r.settings.degrees = 27.;
        r.settings.intensity = 22.;
        r.settings.repeat = [4., 5.];
        let image = Arc::new(image::RgbaImage::from_pixel(
            2,
            3,
            image::Rgba([10, 20, 30, 40]),
        ));
        r.maps.fill(Some(image.clone()));
        let contents = Contents {
            enabled: true,
            items: vec![(0, "墙面".into(), r.clone())],
        };
        let mut doc = decode(&fixture())?;
        let mat = Export::capture(&mut doc.world, contents.clone(), false)?;
        mat.save(&path)?;
        assert!(mat.save(&path).is_err());
        let restored = load_material(&path)?;
        assert_eq!(restored.settings, r.settings);
        assert_eq!(restored.maps[7].as_ref(), Some(&image));
        assert!(Arc::ptr_eq(
            restored.maps[0].as_ref().unwrap(),
            restored.maps[7].as_ref().unwrap()
        ));
        let model = Export::capture(&mut doc.world, contents, true)?;
        for ext in ["usda", "usd", "usdc", "usdz"] {
            let p = dir.path().join(format!("场景.{ext}"));
            model.save(&p)?;
            let mut reopened = Usd.open(&p)?;
            let data = reopened.extract()?;
            assert_eq!(data.transforms.len(), 2);
            assert_eq!(data.vertices.len(), 3);
            let result = &reopened.world.resource::<Contents>().items[0].2;
            assert_eq!(result.settings, r.settings);
            assert_eq!(result.maps, r.maps);
            assert!(Arc::ptr_eq(
                reopened.images[&0].pixels(),
                result.maps[0].as_ref().unwrap()
            ));
            assert!(Arc::ptr_eq(
                result.maps[0].as_ref().unwrap(),
                result.maps[7].as_ref().unwrap()
            ));
        }
        if let Some(dst) = std::env::var_os("RAYWEFT_TEST_EXPORT_DIR") {
            std::fs::rename(dir.path(), dst)?;
        }
        Ok(())
    }
    #[test]
    fn shared_instances_move_independently() -> Result<()> {
        let mut doc = decode(&fixture())?;
        let snap = doc.native_snapshot().unwrap();
        let mut target = threert_render::world::World::default();
        crate::trace::populate(&mut target, &snap)?;
        target.take_changes();
        let id = *snap
            .bindings
            .objects
            .iter()
            .find(|(_, i)| **i == 1)
            .unwrap()
            .0;
        let other = target.objects[&4].matrix;
        let initial = target.objects[&5].matrix;
        let api = crate::transforms::Transforms;
        api.begin(&mut doc.world, id)?;
        let mut changed = api.translate_to(&mut doc.world, glam::Vec3::new(3., 2., 1.))?;
        api.commit(&mut doc.world)?;
        changed.push(id);
        assert_eq!(snap.bindings.stage(&doc.world, &changed, &mut target)?, 1);
        assert_ne!(target.objects[&5].matrix, initial);
        assert_eq!(target.objects[&4].matrix, other);
        assert_eq!(snap.bindings.stage(&doc.world, &changed, &mut target)?, 0);
        assert!(
            snap.bindings
                .stage(&decode(&fixture())?.world, &changed, &mut target)
                .is_err()
        );
        let ids = api.undo(&mut doc.world)?;
        snap.bindings.stage(&doc.world, &ids, &mut target)?;
        assert_eq!(target.objects[&5].matrix, initial);
        Ok(())
    }
    #[test]
    fn shared_mesh_survives_extraction() {
        let mut doc = decode(&fixture()).unwrap();
        let snap = doc.native_snapshot().unwrap();
        let a = &snap.instances;
        assert_eq!(a.len(), 2);
        assert!(Arc::ptr_eq(&a[0].0.0, &a[1].0.0));
        assert_eq!(doc.extract().unwrap().triangles, 2);
        assert!(doc.render_asset.is_none());
    }
    #[test]
    fn malformed_stream_rejected() {
        let mut data = fixture();
        assert!(decode(&data[..data.len() - 1]).is_err());
        *data.last_mut().unwrap() = 1;
        assert!(decode(&data).is_err());
        assert!(decode(b"glTF0000").is_err());
    }
}
