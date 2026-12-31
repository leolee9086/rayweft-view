//! Native ThreeRT scene with a studio sky and the same orbit as the preview.
use crate::camera::{Exposure, ExposureMode, Orbit};
use crate::transforms::camera_frame;
use crate::transforms::lights::Lamp;
use anyhow::{Context, Result, ensure};
use bevy_ecs::entity::Entity;
use glam::{Quat, Vec3};
use serde_json::{from_value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use threert_render::{
    desc::{Camera as Lens, Exposure as Meter},
    gpu::Gpu,
    live::LiveCore,
    world::{Kind, Settings, World},
};

mod caps;
mod clips;
mod frozen;
pub use frozen::{CapturedLighting, EvaluatedScene, FrozenScene};

const CAMERA: u32 = 1;
const WHOLE_ASSET: u32 = 2;
/// 灯具只保存渲染身份。位置和方向始终使用与几何相同的 Node。
#[derive(bevy_ecs::component::Component)]
pub struct RigLight {
    object: u32,
    slot: Option<usize>,
}

fn bind_lights(
    ecs: &mut bevy_ecs::world::World,
    render: &World,
    ids: &[crate::light_rig::InstalledLight],
) -> Result<Vec<bevy_ecs::entity::Entity>> {
    use crate::scene::Node;
    let mut restore = Vec::new();
    let mut existing = std::collections::HashMap::new();
    for (e, light) in ecs
        .query_filtered::<(bevy_ecs::entity::Entity, &RigLight),bevy_ecs::query::Allow<bevy_ecs::entity_disabling::Disabled>>()
        .iter(ecs)
    {
        if let Some(slot) = light.slot {
            existing.insert(slot, e);
        }
    }
    for (index, (id, distribution, profile)) in ids.iter().enumerate() {
        let o = render.objects.get(id).context("灯具未安装")?;
        let local = glam::Mat4::from_rotation_translation(o.rotation, o.position);
        if let Some(&entity) = existing.get(&index) {
            ecs.get_mut::<RigLight>(entity).unwrap().object = *id;
            if ecs.get::<crate::transforms::Parked>(entity).is_some() {
                continue;
            }
            // 同文档重建光追世界时，编辑后的 ECS 位姿优先于灯组初值。
            if ecs.get::<Node>(entity).context("灯具缺少变换")?.global != o.matrix.unwrap_or(local)
            {
                restore.push(entity);
            }
            continue;
        }
        let Kind::Light(source) = &o.kind else {
            anyhow::bail!("灯组中包含非灯光对象")
        };
        ecs.spawn((
            Lamp::new(source).with_profile(profile.clone()),
            distribution.clone(),
            Node {
                source_index: index,
                parent: None,
                local,
                global: local,
            },
            RigLight {
                object: *id,
                slot: Some(index),
            },
            crate::native::Label(o.name.as_str().into()),
        ));
    }
    Ok(restore)
}

#[derive(serde::Serialize)]
pub struct TransformRow {
    pub parent: Option<String>,
    pub local_matrix: [f32; 16],
    pub entity: String,
    pub name: Option<String>,
    pub kind: &'static str,
    pub position: [f32; 3],
    pub world_position: [f32; 3],
}
impl crate::transforms::Transforms {
    pub fn transform_row(
        &self,
        w: &bevy_ecs::world::World,
        e: bevy_ecs::entity::Entity,
    ) -> Option<TransformRow> {
        let n = w.get::<crate::scene::Node>(e)?;
        let label = w.get::<crate::native::Label>(e);
        let kind = if crate::transforms::is_camera(w, e) {
            "camera"
        } else if w.get::<RigLight>(e).is_some()
            || w.get::<crate::light_rig::Photometry>(e).is_some()
        {
            "light"
        } else if crate::transforms::clips::clip(w, e).is_some() {
            "clip"
        } else if w.get::<crate::scene::Geometry>(e).is_some() {
            "mesh"
        } else {
            "group"
        };
        Some(TransformRow {
            parent: n.parent.map(|p| p.to_bits().to_string()),
            entity: e.to_bits().to_string(),
            name: label.map(|l| l.0.to_string()),
            kind,
            position: n.local.w_axis.truncate().to_array(),
            world_position: n.global.w_axis.truncate().to_array(),
            local_matrix: n.local.to_cols_array(),
        })
    }
    pub fn transform_page(
        &self,
        w: &mut bevy_ecs::world::World,
        offset: usize,
    ) -> Vec<TransformRow> {
        w.query_filtered::<bevy_ecs::entity::Entity, bevy_ecs::prelude::With<crate::scene::Node>>()
            .iter(w)
            .skip(offset)
            .take(129)
            .filter_map(|id| self.transform_row(w, id))
            .collect()
    }
    pub fn resolve(&self, w: &bevy_ecs::world::World, s: &str) -> Result<bevy_ecs::entity::Entity> {
        let e = bevy_ecs::entity::Entity::try_from_bits(s.parse()?).context("无效实体句柄")?;
        w.get::<crate::scene::Node>(e).context("节点已移除")?;
        Ok(e)
    }
    pub fn reparent_handles(
        &self,
        w: &mut bevy_ecs::world::World,
        handle: &str,
        parent: Option<&str>,
    ) -> Result<()> {
        let id = self.resolve(w, handle)?;
        let parent = parent.map(|p| self.resolve(w, p)).transpose()?;
        self.reparent(w, id, parent)?;
        Ok(())
    }
    pub fn edit_pose<T>(
        &self,
        w: &mut bevy_ecs::world::World,
        handle: &str,
        edit: crate::transforms::PoseEdit,
        sync: impl FnMut(&bevy_ecs::world::World, &[bevy_ecs::entity::Entity]) -> Result<T>,
    ) -> Result<T> {
        let e = self.resolve(w, handle)?;
        let local = w.get::<crate::scene::Node>(e).context("节点已移除")?.local;
        let next = edit.matrix(local)?;
        self.edit_local(w, e, next, sync)
    }
    pub(crate) fn edit_local<T>(
        &self,
        w: &mut bevy_ecs::world::World,
        e: bevy_ecs::entity::Entity,
        next: glam::Mat4,
        mut sync: impl FnMut(&bevy_ecs::world::World, &[bevy_ecs::entity::Entity]) -> Result<T>,
    ) -> Result<T> {
        self.begin(w, e)?;
        let result = self.preview(w, next).and_then(|ids| sync(w, &ids));
        match result {
            Ok(status) => {
                self.commit(w)?;
                Ok(status)
            }
            Err(err) => {
                let ids = self.cancel(w)?;
                sync(w, &ids)?;
                Err(err)
            }
        }
    }
}
pub struct Trace {
    lights: Vec<crate::light_rig::InstalledLight>,
    bindings: Option<crate::native::InstanceBindings>,
    // 相片求值快照会在建场后立即释放；保活私有模型注册，供后续重建与材质提交使用。
    libraries: crate::mesh_library::Libraries,
    camera_clips: Option<crate::clipping::Visibility>,
    caps: caps::Pool,
    pub(crate) surface_overrides: std::collections::HashMap<usize, rayweft_material_api::Settings>,
    pub core: LiveCore,
    pub world: World,
    size: [u32; 2],
    parked: bool,
    pose: (Vec3, Quat),
    // 灯具实体到渲染对象的映射由 ECS 挂接维护；快照只携带实体号，不持有文档。
    light_objects: HashMap<Entity, u32>,
    // 最近一次应用的显示隐藏快照。与停放/删除的存在性状态正交，框可以为空。
    display_hidden: Option<crate::clipping::Visibility>,
    presence_hidden: HashSet<Entity>,
}

use crate::native::Snapshot;
// 每个共享网格一次注册，材质组复用同一份局部几何，实体仅提交全局矩阵。
// 颜色空间由材质槽决定。原生材质与模型纹理均使用导入时分配的像素。
fn shared_texture(image: &crate::texture::Texture) -> threert_render::world::Texture {
    use threert_render::world::{Texture, TextureSource};
    Texture {
        source: TextureSource::Shared(image.pixels().clone()),
        srgb: true,
        wrap: true,
        repeat: [1.; 2],
        offset: [0.; 2],
    }
}

/// 配光使用刚性坐标架。保持发光轴 Z 和横向 X 的投影，缩放不改变角度表。
impl crate::light_rig::Photometry {
    /// 在没有渲染器时也执行同一坐标架校验，避免拖动后才在异步挂接时发现错误。
    pub fn validate_pose(&self, m: glam::Mat4) -> Result<()> {
        light_frame(m).map(drop)
    }
}
pub fn light_frame(m: glam::Mat4) -> Result<glam::Mat4> {
    let z = m
        .z_axis
        .truncate()
        .try_normalize()
        .context("无效灯具光轴")?;
    let y = z
        .cross(m.x_axis.truncate())
        .try_normalize()
        .context("无效灯具横轴")?;
    ensure!(y.dot(m.y_axis.truncate()) > 0., "镜像配光需要显式定义手性");
    let x = y.cross(z);
    Ok(glam::Mat4::from_cols(
        x.extend(0.),
        y.extend(0.),
        z.extend(0.),
        m.w_axis,
    ))
}

/// 只反映实际提交的渲染矩阵，不按选区或包含的灯具数量猜测历史是否失效。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StagedTransforms {
    pub(crate) updated: usize,
    pub(crate) light_moved: bool,
}

impl crate::native::InstanceBindings {
    pub(crate) fn object_id(index: usize) -> anyhow::Result<u32> {
        u32::try_from(index)?
            .checked_add(4)
            .context("渲染对象编号已满")
    }
    pub(crate) fn stage(
        &self,
        source: &bevy_ecs::world::World,
        changed: &[bevy_ecs::entity::Entity],
        target: &mut threert_render::world::World,
    ) -> Result<StagedTransforms> {
        ensure!(source.id() == self.world, "变换来自另一份文档");
        let mut pending = std::collections::HashMap::with_capacity(changed.len());
        let mut light_moved = false;
        for entity in changed {
            let node = source
                .get::<crate::scene::Node>(*entity)
                .context("失效的变换实体")?;
            if crate::transforms::is_camera(source, *entity) {
                camera_frame(node.global)?;
                continue;
            }
            let id = if let Some(light) = source.get::<RigLight>(*entity) {
                ensure!(
                    matches!(
                        target.objects.get(&light.object).map(|o| &o.kind),
                        Some(Kind::Light(_))
                    ),
                    "灯具绑定已失效"
                );
                light.object
            } else if let Some(&index) = self.objects.get(entity) {
                Self::object_id(index)?
            } else {
                // 纯层级节点由子实体的世界矩阵体现。
                ensure!(
                    source.get::<crate::scene::Geometry>(*entity).is_none(),
                    "新增几何尚未同步"
                );
                continue;
            };
            let object = target.objects.get(&id).context("渲染对象已移除")?;
            let light = matches!(object.kind, Kind::Light(_));
            let m = if light {
                light_frame(node.global)?
            } else {
                node.global
            };
            // 导入的灯具可能仍以平移、旋转和缩放表示，第一次收到等价矩阵也无需提交。
            if object.matrix.unwrap_or_else(|| object.local()) != m {
                ensure!(m.is_finite() && m.inverse().is_finite(), "实例变换不可逆");
                light_moved |= light;
                pending.insert(id, m);
            }
        }
        // 同帧反复拖动只读取最终状态，所有实体校验通过后再通知 ThreeRT。
        for (&id, &m) in &pending {
            target.set_matrix(id, m)?;
        }
        Ok(StagedTransforms {
            updated: pending.len(),
            light_moved,
        })
    }
}
/// 共享一套顶点编码，来源只负责解释各子网格的材质槽。
fn mesh_data(
    mesh: &crate::scene::Geometry,
    mut slot: impl FnMut(&crate::scene::Primitive) -> Result<u32>,
) -> Result<(threert_render::world::Geometry, Vec<u32>)> {
    let mut g = threert_render::world::Geometry::default();
    let mut materials = Vec::<u32>::new();
    for p in mesh.0.iter() {
        let base = u32::try_from(g.positions.len() / 3)?;
        u32::try_from(g.positions.len() / 3 + p.positions.len())?;
        g.groups.push([
            g.indices.len().try_into()?,
            p.indices.len().try_into()?,
            materials.len().try_into()?,
        ]);
        materials.push(slot(p)?);
        g.positions.extend_from_slice(p.positions.as_flattened());
        g.normals.extend_from_slice(p.normals.as_flattened());
        // ThreeRT 原生网格按 V 向上接收，预览与原生资产按图片行序。
        g.uvs.extend(p.uv.iter().flat_map(|&[u, v]| [u, 1. - v]));
        g.indices.extend(p.indices.iter().map(|&i| base + i));
    }
    Ok((g, materials))
}

pub(crate) fn populate(w: &mut World, src: &Snapshot) -> Result<()> {
    use std::{collections::HashMap, sync::Arc};
    for (&id, data) in &src.images {
        w.set_texture(id.try_into()?, shared_texture(data))?;
    }
    for (&id, m) in src.materials.iter() {
        let original = m.settings();
        let s = src.surfaces.get(&id).unwrap_or(&original);
        let [r, g, b, a] = s.base;
        // 与实时 Coating 一致；ThreeRT 在打包 GPU 材质时将发射色乘以强度。
        let mut desc = json!({"name":m.name,"color":[r,g,b],"opacity":a,"metalness":s.metal,"roughness":s.rough,"emissive":s.emission,"emissiveIntensity":s.intensity,"map":m.image,"doubleSided":s.double,"alphaTest":m.cutoff,"transparent":a<1.});
        if src.surfaces.contains_key(&id) {
            desc["transmission"] = json!(s.transmission);
            desc["ior"] = json!(s.ior);
            desc["thinWalled"] = json!(s.thin);
        }
        w.set_material(id.try_into()?, from_value(desc)?);
    }
    let mut meshes = HashMap::new();
    let uris = src
        .libraries
        .0
        .iter()
        .map(|library| library.uri())
        .collect::<Result<Vec<_>>>()?;
    for (index, (mesh, matrix, name, source)) in src.instances.iter().enumerate() {
        if let Some(source) = source {
            let id = crate::native::InstanceBindings::object_id(index)?;
            let uri = uris.get(source.library).context("实例网格库越界")?;
            w.set_object(
                id,
                name.to_string(),
                None,
                Kind::Model {
                    uri: (*uri).to_owned(),
                    nodes: Some(vec![source.mesh.to_string()]),
                    animation: None,
                    functions: vec![],
                },
                true,
                false,
            )?;
            w.set_matrix(id, *matrix)?;
            continue;
        }
        let key = Arc::as_ptr(&mesh.0) as *const crate::scene::Primitive;
        let next = u32::try_from(meshes.len())?;
        if let std::collections::hash_map::Entry::Vacant(slot) = meshes.entry(key) {
            let (g, materials) = mesh_data(mesh, |p| {
                Ok(p.material.context("缺少原生材质")?.try_into()?)
            })?;
            w.set_geometry(next, g)?;
            slot.insert((next, materials));
        }
        let (geometry, materials) = &meshes[&key];
        let id = crate::native::InstanceBindings::object_id(index)?;
        w.set_object(
            id,
            name.to_string(),
            None,
            Kind::Mesh {
                geometry: *geometry,
                material: materials[0],
                materials: materials.clone(),
                own_blas: false,
            },
            true,
            false,
        )?;
        w.set_matrix(id, *matrix)?;
    }
    crate::diagnostic!(
        "native_rt_meshes={} instances={}",
        meshes.len(),
        src.instances.len()
    );
    Ok(())
}
/// 标定光源是物理边界条件，不改变材质、相机和光追路径。
#[derive(Clone, Default)]
pub enum Illumination {
    #[default]
    Studio,
    UniformSky(f32),
    /// 读自文档的已提交线性天球和太阳，不包含动态渲染对象号。
    Environment(
        crate::environment::Lighting,
        Option<std::sync::Arc<crate::light_rig::Rig>>,
    ),
    Rig(std::sync::Arc<crate::light_rig::Rig>, f32),
    Captured(std::sync::Arc<CapturedLighting>),
}

impl Illumination {
    /// 允许灯具与环境共存；无环境时，显式灯组沿用黑天，只有两者都没有才使用默认影棚。
    pub fn from_scene(
        sky: Option<crate::environment::Lighting>,
        rig: Option<std::sync::Arc<crate::light_rig::Rig>>,
    ) -> Self {
        match (sky, rig) {
            (Some(sky), rig) => Self::Environment(sky, rig),
            (None, Some(rig)) => Self::Rig(rig, 0.),
            (None, None) => Self::Studio,
        }
    }
    fn background_ev(&self) -> f32 {
        match self {
            Self::Captured(s) => s.background_ev,
            Self::Environment(sky, _) => sky.background_ev,
            _ => 0.,
        }
    }
}
fn meter(exposure: Exposure) -> Meter {
    match exposure.mode {
        ExposureMode::Manual | ExposureMode::Physical => Meter::Manual {
            ev100: exposure.manual_ev100(),
        },
        ExposureMode::Auto => Meter::Auto {
            compensation: exposure.compensation,
            min_ev100: Exposure::AUTO_MIN_EV100,
            max_ev100: Exposure::AUTO_MAX_EV100,
        },
    }
}

fn studio(
    uri: String,
    camera: Orbit,
    native: Option<&Snapshot>,
    light: Illumination,
) -> Result<(World, Vec<crate::light_rig::InstalledLight>)> {
    let mut world = World::default();
    let mut lights = Vec::new();
    // 主射线采用与光栅、选区一致的前向近面。描述符要求有限 far，
    // ThreeRT 主射线没有远裁面，使用引擎的无穷距离哨值。
    let lens = Lens {
        near: camera.near_clip(),
        far: 3.0e38,
        fov: camera.vertical_fov(),
        exposure: meter(camera.exposure()),
        dof: None,
    };
    world.set_object(
        CAMERA,
        "Orbit".into(),
        None,
        Kind::Camera(lens),
        true,
        false,
    )?;
    world.set_transform(CAMERA, camera.eye(), camera.rotation(), Vec3::ONE)?;
    if let Some(snapshot) = native {
        populate(&mut world, snapshot)?;
    } else {
        // 保留 glTF 原生 PBR 输入，让上游处理纹理、UV 和实例化。
        world.set_object(
            WHOLE_ASSET,
            "Asset".into(),
            None,
            Kind::Model {
                uri,
                nodes: None,
                animation: None,
                functions: vec![],
            },
            true,
            false,
        )?;
    }
    match light {
        Illumination::Captured(s) => s.install(&mut world)?,
        Illumination::Rig(rig, l) => {
            ensure!(l.is_finite() && l >= 0., "环境辐亮度必须有限且非负");
            world.set_environment(from_value(json!({"sky":{"type":"color","color":[1.,1.,1.],"intensity":l,"skyLightIntensity":1.}}))?);
            // 3 是可编辑环境主灯的固定句柄，空场强度为零，不能覆盖场景太阳。
            let key = from_value(
                json!({"type":"directional","color":[1.,1.,1.],"intensity":0.,"angularDiameter":0.,"castShadow":true}),
            )?;
            world.set_object(
                3,
                "Environment key".into(),
                None,
                Kind::Light(key),
                true,
                false,
            )?;
            lights = rig.install_with_ids(&mut world)?;
        }
        Illumination::UniformSky(l) => {
            ensure!(l.is_finite() && l >= 0., "天空辐亮度必须有限且非负");
            world.set_environment(from_value(json!({"sky":{"type":"color","color":[1.,1.,1.],"intensity":l,"skyLightIntensity":1.}}))?);
        }
        Illumination::Studio | Illumination::Environment(..) => {
            let mut environment = world.environment.clone();
            environment.sky = crate::environment::studio_sky(0.);
            environment.background = Some([0.055, 0.066, 0.086]);
            world.set_environment(environment);
            let key = from_value(
                json!({"type":"directional","color":[1.0,0.96,0.9],"intensity":2.5,"angularDiameter":12.,"castShadow":true}),
            )?;
            world.set_object(3, "Key".into(), None, Kind::Light(key), true, false)?;
            world.set_transform(
                3,
                Vec3::ZERO,
                Quat::from_rotation_y(-0.6) * Quat::from_rotation_x(-0.8),
                Vec3::ONE,
            )?;
            if let Illumination::Environment(sky, rig) = light {
                if let Some(rig) = rig {
                    lights = rig.install_fixtures(&mut world)?;
                }
                sky.apply(&mut world)?;
            }
        }
    }
    world.set_settings(Settings {
        camera: Some(CAMERA),
        ..Default::default()
    });
    Ok((world, lights))
}
// HostModel 只在空资产根下解析。文档持有已校验的所有来源，无需借用第一个文件的目录。
fn asset_root<'a>(path: &'a Path, src: Option<&Snapshot>) -> Result<&'a Path> {
    if src.is_some_and(|s| !s.libraries.0.is_empty()) {
        return Ok(Path::new(""));
    }
    path.parent().context("GLB parent")
}
/// 提交被拒绝时先恢复光源表，再让外层撤回 ECS 值。恢复本身失败时保留两次错误。
fn commit_light(
    world: &mut World,
    object: u32,
    lamp: &Lamp,
    mut commit: impl FnMut(&mut World) -> Result<bool>,
) -> Result<bool> {
    let Kind::Light(light) = &world.objects.get(&object).context("灯具已移除")?.kind else {
        anyhow::bail!("渲染对象不是灯光");
    };
    let original = light.clone();
    world.set_light(object, lamp.output(&original)?)?;
    match commit(world) {
        Ok(rebuilt) => Ok(rebuilt),
        Err(err) => {
            world.set_light(object, original)?;
            commit(world)
                .with_context(|| format!("灯光更新失败（{err:#}），恢复渲染状态也失败"))?;
            Err(err)
        }
    }
}

/// 比较上次与本次显示隐藏集合、停放状态和渲染对象表，列出需要切换可见性的对象。
/// 实体先按逐实例网格、再按灯具映射；无关实体、已移除对象和可见性未变的对象不产生提交。
fn hidden_changes(
    bindings: Option<&crate::native::InstanceBindings>,
    light_objects: &HashMap<Entity, u32>,
    objects: &std::collections::BTreeMap<u32, threert_render::world::Object>,
    old: Option<&crate::clipping::Visibility>,
    new: Option<&crate::clipping::Visibility>,
    presence_hidden: &HashSet<Entity>,
) -> Vec<(u32, bool)> {
    let lookup = |entity: Entity| -> Option<u32> {
        if let Some(&index) = bindings.and_then(|b| b.objects.get(&entity)) {
            return crate::native::InstanceBindings::object_id(index).ok();
        }
        light_objects.get(&entity).copied()
    };
    let hidden = new.map(crate::clipping::Visibility::hidden_ids);
    let mut seen = HashSet::new();
    let mut changes = Vec::new();
    for entity in old
        .iter()
        .flat_map(|view| view.hidden_ids().iter())
        .chain(hidden.into_iter().flatten())
        .copied()
    {
        if !seen.insert(entity) {
            continue;
        }
        let Some(object) = lookup(entity) else {
            continue;
        };
        let Some(current) = objects.get(&object) else {
            continue;
        };
        // 停放/删除的存在性与显示隐藏正交：任一隐藏来源都不可见。
        let shown =
            !hidden.is_some_and(|ids| ids.contains(&entity)) && !presence_hidden.contains(&entity);
        if current.visible != shown {
            changes.push((object, shown));
        }
    }
    // 集合遍历无序；按对象号排序使提交和测试可复现。
    changes.sort_unstable_by_key(|&(object, _)| object);
    changes
}

impl Trace {
    /// 调用前由 Document 验证自包含 GLB；上游从同一资产路径读取材质。
    pub fn open(gpu: Gpu, path: &Path, camera: Orbit, size: [u32; 2]) -> Result<Self> {
        Self::open_asset(gpu, path, camera, size, None)
    }
    pub fn open_asset(
        gpu: Gpu,
        path: &Path,
        camera: Orbit,
        size: [u32; 2],
        native: Option<&Snapshot>,
    ) -> Result<Self> {
        Self::open_lit(gpu, path, camera, size, native, Illumination::Studio)
    }
    pub fn open_lit(
        gpu: Gpu,
        path: &Path,
        camera: Orbit,
        size: [u32; 2],
        native: Option<&Snapshot>,
        light: Illumination,
    ) -> Result<Self> {
        // 视口、冻结摄影场景及无窗口出图共用此入口。硬件可用不代表管线契约成立；
        // 外部传入预览或场景特化设备时必须拒绝，不能借此绕过光纬的统一光追管线。
        crate::device::require_trace(&gpu)?;
        ensure!(
            gpu.hwrt
                && gpu
                    .device
                    .features()
                    .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
            "hardware ray queries unavailable"
        );
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("GLB file name")?;
        let assets = asset_root(path, native)?;
        let background = light.background_ev();
        let (mut world, lights) = studio(name.to_owned(), camera, native, light)?;
        let mut core = LiveCore::new(
            gpu,
            &world,
            assets,
            &threert_render::default_presets_dir(),
            size[0],
            size[1],
        )?;
        core.set_background_ev(background);
        world.take_changes();
        Ok(Self {
            lights,
            bindings: native.map(|s| s.bindings.clone()),
            libraries: native.map(|s| s.libraries.clone()).unwrap_or_default(),
            camera_clips: None,
            caps: caps::Pool::default(),
            surface_overrides: native.map(|s| s.surfaces.clone()).unwrap_or_default(),
            core,
            world,
            size,
            parked: false,
            pose: (camera.eye(), camera.rotation()),
            light_objects: HashMap::new(),
            display_hidden: None,
            presence_hidden: HashSet::new(),
        })
    }
    pub fn reopen(&mut self, path: &Path, camera: Orbit, size: [u32; 2]) -> Result<()> {
        self.reopen_asset(path, camera, size, None)
    }
    pub fn reopen_asset(
        &mut self,
        path: &Path,
        camera: Orbit,
        size: [u32; 2],
        native: Option<&Snapshot>,
    ) -> Result<()> {
        self.reopen_lit(path, camera, size, native, Illumination::Studio)
    }
    pub fn reopen_lit(
        &mut self,
        path: &Path,
        camera: Orbit,
        size: [u32; 2],
        native: Option<&Snapshot>,
        light: Illumination,
    ) -> Result<()> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("GLB file name")?;
        let background = light.background_ev();
        let (mut world, lights) = studio(name.to_owned(), camera, native, light)?;
        self.core.set_background_ev(background);
        self.core.open(&world, asset_root(path, native)?)?;
        world.take_changes();
        self.world = world;
        self.lights = lights;
        self.bindings = native.map(|s| s.bindings.clone());
        self.libraries = native.map(|s| s.libraries.clone()).unwrap_or_default();
        self.camera_clips = None;
        self.caps = caps::Pool::default();
        self.surface_overrides = native.map(|s| s.surfaces.clone()).unwrap_or_default();
        // 新渲染世界的对象默认可见；显示隐藏集合和存在性由随后的挂接与视图同步重新应用。
        self.light_objects.clear();
        self.display_hidden = None;
        self.presence_hidden.clear();
        self.pose = (camera.eye(), camera.rotation());
        self.update(camera, size)
    }
    /// 导入线程返回后在文档所有者线程执行，后台光追保持无 ECS 锁。
    pub fn attach_camera(&mut self, w: &mut bevy_ecs::world::World, cam: Orbit) -> Result<()> {
        let b = self
            .bindings
            .get_or_insert_with(|| crate::native::InstanceBindings {
                world: w.id(),
                objects: Default::default(),
            });
        ensure!(b.world == w.id(), "相机文档不匹配");
        crate::transforms::Transforms.attach_camera(w, cam);
        Ok(())
    }
    pub fn navigation(
        &self,
        api: &crate::transforms::Transforms,
        w: &mut bevy_ecs::world::World,
        cam: Orbit,
    ) -> Result<bool> {
        api.navigation(w, cam)
    }
    pub fn pull_camera(&self, w: &mut bevy_ecs::world::World, cam: &mut Orbit) -> Result<bool> {
        crate::transforms::Transforms.pull_camera(w, cam)
    }
    /// 显示状态隐藏集合：与裁剪框正交，作用于全部光线（主光、阴影、反射、遮挡、发光）和灯具照明。
    /// 只切换渲染对象可见性，不改文档灯具、材质或实体；隐藏是整体剔除，不是只裁主光线。
    pub fn sync_hidden(
        &mut self,
        world: bevy_ecs::world::WorldId,
        snapshot: Option<&crate::clipping::Visibility>,
    ) -> Result<bool> {
        if let Some(bindings) = &self.bindings {
            ensure!(bindings.world == world, "显示隐藏和光追场景来自不同文档");
        }
        // 整件资产只有一个渲染对象：只隐藏灯和辅助图标仍可精确处理，几何隐藏必须明确拒绝。
        if snapshot.is_some_and(crate::clipping::Visibility::hides_geometry)
            && (self.bindings.is_none() || self.world.objects.contains_key(&WHOLE_ASSET))
        {
            anyhow::bail!("该资产缺少逐实例绑定，不能按实体隐藏几何");
        }
        // 同一隐藏集合（共享分配）无需重复提交；新绑定的对象在挂接处按当前集合设置。
        let same = match (&self.display_hidden, snapshot) {
            (None, None) => true,
            (Some(old), Some(next)) => std::ptr::eq(old.hidden_ids(), next.hidden_ids()),
            _ => false,
        };
        if same {
            self.display_hidden = snapshot.cloned();
            return Ok(false);
        }
        self.apply_hidden(snapshot)
    }

    fn apply_hidden(&mut self, snapshot: Option<&crate::clipping::Visibility>) -> Result<bool> {
        let old = self.display_hidden.take();
        let restore = old.clone();
        let changes = hidden_changes(
            self.bindings.as_ref(),
            &self.light_objects,
            &self.world.objects,
            old.as_ref(),
            snapshot,
            &self.presence_hidden,
        );
        if changes.is_empty() {
            self.display_hidden = snapshot.cloned();
            return Ok(false);
        }
        let mut world = self.world.clone();
        for (object, shown) in changes {
            if let Err(err) = world.set_visible(object, shown) {
                self.display_hidden = restore;
                return Err(err);
            }
        }
        match self.core.commit(&mut world) {
            Ok(rebuilt) => {
                self.world = world;
                self.display_hidden = snapshot.cloned();
                // 隐藏改变遮挡、阴影、反射和发光，旧累积不再代表当前场景。
                self.core.reset_history();
                Ok(rebuilt)
            }
            Err(err) => {
                self.display_hidden = restore;
                Err(err)
            }
        }
    }
    /// 单灯修改只替换光源表项。避免为调光复制整个场景或重新读取 IES。
    pub fn sync_light(
        &mut self,
        ecs: &bevy_ecs::world::World,
        entity: bevy_ecs::entity::Entity,
    ) -> Result<bool> {
        ensure!(
            self.bindings.as_ref().is_some_and(|b| b.world == ecs.id()),
            "灯具文档不匹配"
        );
        let object = ecs.get::<RigLight>(entity).context("灯具尚未绑定")?.object;
        let lamp = ecs.get::<Lamp>(entity).context("缺少灯光参数")?;
        let rebuilt = commit_light(&mut self.world, object, lamp, |w| self.core.commit(w))?;
        self.light_objects.insert(entity, object);
        self.core.reset_history();
        Ok(rebuilt)
    }
    /// 只为尚未绑定的文档灯具分配 ThreeRT 编号。一次批量构建，完成后才发布绑定。
    pub fn attach_photometry(&mut self, ecs: &mut bevy_ecs::world::World) -> Result<bool> {
        use crate::{light_rig::Photometry, native::Label, scene::Node};
        use bevy_ecs::prelude::{Entity, Without};
        ensure!(
            self.bindings.as_ref().is_some_and(|b| b.world == ecs.id()),
            "灯具文档不匹配"
        );
        let mut pending =
            ecs.query_filtered::<(Entity, &Node, &Label, &Photometry), Without<RigLight>>();
        let mut lights = pending.iter(ecs).peekable();
        if lights.peek().is_none() {
            return Ok(false);
        }
        let presence = self.presence_hidden.clone();
        self.commit_presence(ecs, self.world.clone(), false, &presence)
    }
    /// 子树的可见性和本次恢复时需要重绑的配光灯共用一次提交。
    pub fn sync_presence(
        &mut self,
        ecs: &mut bevy_ecs::world::World,
        ids: &[bevy_ecs::entity::Entity],
        present: bool,
    ) -> Result<bool> {
        use crate::{light_rig::Photometry, scene::Node};
        if !ids.iter().any(|&id| {
            ecs.get::<RigLight>(id).is_some()
                || ecs.get::<Photometry>(id).is_some()
                || ecs.get::<crate::scene::Geometry>(id).is_some()
        }) {
            return Ok(false);
        }
        let b = self.bindings.as_ref().context("当前资产缺少实体映射")?;
        ensure!(b.world == ecs.id(), "渲染绑定来自其他文档");
        let mut next = self.world.clone();
        let mut changed = false;
        let mut presence = self.presence_hidden.clone();
        for &entity in ids {
            if ecs.get::<RigLight>(entity).is_some()
                || ecs.get::<Photometry>(entity).is_some()
                || ecs.get::<crate::scene::Geometry>(entity).is_some()
            {
                if present {
                    presence.remove(&entity);
                } else {
                    presence.insert(entity);
                }
            }
            let object = if let Some(light) = ecs.get::<RigLight>(entity) {
                light.object
            } else if let Some(index) = b.objects.get(&entity) {
                crate::native::InstanceBindings::object_id(*index)?
            } else {
                ensure!(
                    ecs.get::<crate::scene::Geometry>(entity).is_none(),
                    "几何绑定尚未完成"
                );
                continue;
            };
            // 停放/删除与显示隐藏正交：恢复存在也不得显示仍被隐藏的分支。
            let shown = present
                && !self
                    .display_hidden
                    .as_ref()
                    .is_some_and(|view| view.hidden(entity));
            next.set_visible(object, shown)?;
            changed = true;
            // 跨追加的恢复可能带回已移动的灯具，灯组快照只包含导入时的位姿。
            if present {
                let node = ecs.get::<Node>(entity).context("恢复时缺少变换")?;
                let matrix = if ecs.get::<RigLight>(entity).is_some() {
                    light_frame(node.global)?
                } else {
                    node.global
                };
                next.set_matrix(object, matrix)?;
            }
            if let Some(light) = ecs.get::<RigLight>(entity) {
                self.light_objects.insert(entity, light.object);
            }
        }
        let result = self.commit_presence(ecs, next, changed, &presence);
        if result.is_ok() {
            self.presence_hidden = presence;
        }
        result
    }
    fn commit_presence(
        &mut self,
        ecs: &mut bevy_ecs::world::World,
        mut next: World,
        changed: bool,
        presence: &HashSet<Entity>,
    ) -> Result<bool> {
        use crate::{light_rig::Photometry, native::Label, scene::Node};
        use bevy_ecs::prelude::{Entity, Without};
        let mut pending =
            ecs.query_filtered::<(Entity, &Node, &Label, &Photometry), Without<RigLight>>();
        let lights = pending.iter(ecs);
        let mut added = Vec::new();
        let mut id = next.objects.keys().next_back().copied().unwrap_or(0).max(3);
        for (entity, node, label, profile) in lights {
            id = id.checked_add(1).context("灯具编号耗尽")?;
            let pose = light_frame(node.global)?;
            next.set_object(
                id,
                label.0.to_string(),
                None,
                Kind::Light(
                    ecs.get::<Lamp>(entity)
                        .context("配光灯缺少参数")?
                        .output(&profile.light)?,
                ),
                true,
                false,
            )?;
            // 新灯具按当前显示状态与存在性决定可见性；直接写字段，避免把新增项标成已存在对象的显隐变更。
            let shown = !self
                .display_hidden
                .as_ref()
                .is_some_and(|view| view.hidden(entity))
                && !presence.contains(&entity);
            if !shown {
                next.objects.get_mut(&id).context("新灯具对象丢失")?.visible = false;
            }
            next.set_transform(
                id,
                pose.w_axis.truncate(),
                Quat::from_mat4(&pose).normalize(),
                Vec3::ONE,
            )?;
            added.push((entity, id));
        }
        if added.is_empty() && !changed {
            return Ok(false);
        }
        let rebuilt = self.core.commit(&mut next)?;
        self.world = next;
        self.core.reset_history();
        for (entity, object) in added {
            ecs.entity_mut(entity)
                .insert(RigLight { object, slot: None });
            self.light_objects.insert(entity, object);
        }
        Ok(rebuilt)
    }
    /// 仅移除运行时创建的动态灯具（IES 配光灯或粘贴进来的灯组灯具）。新场景和绑定在提交成功后一起发布，
    /// 撤销失败时旧槽位仍归原实体，重做时由 attach_photometry 重新分配。
    pub fn detach_photometry(
        &mut self,
        ecs: &mut bevy_ecs::world::World,
        id: bevy_ecs::entity::Entity,
    ) -> Result<bool> {
        ensure!(
            self.bindings.as_ref().is_some_and(|b| b.world == ecs.id()),
            "灯具文档不匹配"
        );
        let binding = ecs.get::<RigLight>(id).context("找不到光度灯渲染绑定")?;
        ensure!(binding.slot.is_none(), "仅运行时配光灯支持单独移除");
        let object = binding.object;
        let light = self
            .world
            .objects
            .get(&object)
            .context("动态灯具渲染对象已移除")?;
        ensure!(
            matches!(light.kind, Kind::Light(_)),
            "灯具绑定与渲染对象不匹配"
        );
        let mut next = self.world.clone();
        ensure!(next.remove(object) == [object], "不能连带移除其他渲染对象");
        let rebuilt = self.core.commit(&mut next)?;
        self.world = next;
        self.core.reset_history();
        ecs.entity_mut(id).remove::<RigLight>();
        self.light_objects.remove(&id);
        Ok(rebuilt)
    }
    pub fn attach_lights(&mut self, ecs: &mut bevy_ecs::world::World) -> Result<()> {
        // 新场景对象编号会随几何增长而变化。动态 IES 在 attach_photometry 中按实体重新分配。
        let dynamic: Vec<_> = ecs
            .query_filtered::<bevy_ecs::entity::Entity, (
                bevy_ecs::prelude::With<crate::light_rig::Photometry>,
                bevy_ecs::query::Allow<bevy_ecs::entity_disabling::Disabled>,
                bevy_ecs::prelude::With<RigLight>,
            )>()
            .iter(ecs)
            .collect();
        for e in dynamic {
            ecs.entity_mut(e).remove::<RigLight>();
        }
        // 启动灯具的实体绑定可能因换模、重建而重排；在挂接后按 ECS 当前绑定刷新映射。
        self.light_objects.clear();
        if self.lights.is_empty() {
            self.restore_visibility(ecs)?;
            return self.reapply_hidden();
        }
        let bindings = self
            .bindings
            .get_or_insert_with(|| crate::native::InstanceBindings {
                world: ecs.id(),
                objects: Default::default(),
            });
        ensure!(bindings.world == ecs.id(), "灯组与文档不匹配");
        let restore = bind_lights(ecs, &self.world, &self.lights)?;
        {
            use bevy_ecs::{entity_disabling::Disabled, prelude::Entity};
            self.light_objects = ecs
                .query_filtered::<(Entity, &RigLight), bevy_ecs::query::Allow<Disabled>>()
                .iter(ecs)
                .map(|(entity, light)| (entity, light.object))
                .collect();
        }
        if !restore.is_empty() {
            self.sync_transforms(ecs, &restore)?;
        }
        // 追加模型会从原灯组重新生成光源。包括停放的灯，恢复其参数后再恢复可见性。
        let mut edited = false;
        for (binding,lamp) in ecs.query_filtered::<(&RigLight,&Lamp),bevy_ecs::query::Allow<bevy_ecs::entity_disabling::Disabled>>().iter(ecs) {
            if binding.slot.is_none() || !lamp.changed() {continue;}
            let Kind::Light(source)=&self.world.objects.get(&binding.object).context("新场景缺少启动灯具")?.kind else {anyhow::bail!("新场景灯具类型错误")};
            self.world.set_light(binding.object,lamp.output(source)?)?;
            edited=true;
        }
        if edited {
            self.core.commit(&mut self.world)?;
        }
        self.restore_visibility(ecs)?;
        self.reapply_hidden()
    }
    /// 重新挂接灯具后，把当前显示隐藏集合再次落到渲染对象上（新绑定默认可见）。
    fn reapply_hidden(&mut self) -> Result<()> {
        let Some(view) = self.display_hidden.clone() else {
            return Ok(());
        };
        let changes = hidden_changes(
            self.bindings.as_ref(),
            &self.light_objects,
            &self.world.objects,
            Some(&view),
            Some(&view),
            &self.presence_hidden,
        );
        if changes.is_empty() {
            return Ok(());
        }
        let mut world = self.world.clone();
        for (object, shown) in changes {
            world.set_visible(object, shown)?;
        }
        self.core.commit(&mut world)?;
        self.world = world;
        self.core.reset_history();
        Ok(())
    }
    fn restore_visibility(&mut self, ecs: &mut bevy_ecs::world::World) -> Result<()> {
        use bevy_ecs::{
            entity_disabling::Disabled,
            prelude::{Entity, With},
        };
        let hidden = ecs
            .query_filtered::<Entity, (With<Disabled>, With<crate::transforms::Parked>)>()
            .iter(ecs)
            .collect::<Vec<_>>();
        if !hidden.is_empty() {
            self.sync_presence(ecs, &hidden, false)?;
        }
        Ok(())
    }
    /// 渲染映射只校验文档身份；有无可见图元不能决定实体是否存在。
    pub fn transform_row(
        &self,
        w: &bevy_ecs::world::World,
        e: bevy_ecs::entity::Entity,
    ) -> Option<TransformRow> {
        if self.bindings.as_ref()?.world != w.id() {
            return None;
        }
        crate::transforms::Transforms.transform_row(w, e)
    }
    pub fn transform_page(
        &self,
        w: &mut bevy_ecs::world::World,
        offset: usize,
    ) -> Result<Vec<TransformRow>> {
        let Some(b) = &self.bindings else {
            return Ok(Vec::new());
        };
        ensure!(w.id() == b.world, "文档已切换");
        Ok(crate::transforms::Transforms.transform_page(w, offset))
    }
    pub fn translate_entity(
        &mut self,
        api: &crate::transforms::Transforms,
        w: &mut bevy_ecs::world::World,
        handle: &str,
        position: [f32; 3],
    ) -> Result<(usize, bool)> {
        self.edit_entity(
            api,
            w,
            handle,
            crate::transforms::PoseEdit {
                position: Some(position),
                rotate_deg: None,
                scale_by: None,
            },
        )
    }
    fn world_ids(
        &self,
        w: &bevy_ecs::world::World,
        handles: &[String],
    ) -> Result<Vec<bevy_ecs::entity::Entity>> {
        let b = self.bindings.as_ref().context("场景缺少实体绑定")?;
        ensure!(b.world == w.id(), "文档已切换");
        crate::transforms::Transforms.resolve_selection(w, handles)
    }
    pub fn start_world_drag(
        &self,
        api: &crate::transforms::Transforms,
        w: &mut bevy_ecs::world::World,
        handles: &[String],
    ) -> Result<()> {
        let ids = self.world_ids(w, handles)?;
        api.begin_world(w, &ids)
    }
    pub fn drag_world(
        &mut self,
        api: &crate::transforms::Transforms,
        w: &mut bevy_ecs::world::World,
        offset: [f32; 3],
        finish: Option<bool>,
    ) -> Result<(usize, bool)> {
        let delta = if finish == Some(false) {
            glam::Mat4::IDENTITY
        } else {
            glam::Mat4::from_translation(offset.into())
        };
        let result = api.preview_world(w, delta, |source, changed| {
            self.sync_transforms(source, changed)
        })?;
        if let Some(commit) = finish {
            api.finish_world(w, commit)?;
        }
        Ok(result)
    }
    pub fn edit_world(
        &mut self,
        api: &crate::transforms::Transforms,
        w: &mut bevy_ecs::world::World,
        handles: &[String],
        edit: crate::transforms::WorldEdit,
    ) -> Result<(usize, bool)> {
        let ids = self.world_ids(w, handles)?;
        api.world_batch(w, &ids, edit.matrix()?, |source, changed| {
            self.sync_transforms(source, changed)
        })
    }
    pub fn reparent_entity(
        &mut self,
        api: &crate::transforms::Transforms,
        w: &mut bevy_ecs::world::World,
        handle: &str,
        parent: Option<&str>,
    ) -> Result<()> {
        let b = self.bindings.as_ref().context("场景缺少实体绑定")?;
        ensure!(w.id() == b.world, "文档已切换");
        api.reparent_handles(w, handle, parent)
    }
    pub fn edit_entity(
        &mut self,
        api: &crate::transforms::Transforms,
        w: &mut bevy_ecs::world::World,
        handle: &str,
        edit: crate::transforms::PoseEdit,
    ) -> Result<(usize, bool)> {
        let b = self.bindings.as_ref().context("场景缺少实体绑定")?;
        ensure!(w.id() == b.world, "文档已切换");
        api.edit_pose(w, handle, edit, |source, ids| {
            self.sync_transforms(source, ids)
        })
    }
    /// 批量提交一次；返回实际写入数量和 ThreeRT 是否发生结构重建。
    pub fn sync_transforms(
        &mut self,
        source: &bevy_ecs::world::World,
        changed: &[bevy_ecs::entity::Entity],
    ) -> Result<(usize, bool)> {
        let bindings = self.bindings.as_ref().context("当前资产缺少原生实体映射")?;
        let staged = bindings.stage(source, changed, &mut self.world)?;
        if staged.updated == 0 {
            return Ok((0, false));
        }
        let rebuilt = self.core.commit(&mut self.world)?;
        // 灯具移动时，静止受光面的深度和法线不变，几何重投影不能识别旧光斑。
        // 与调光共用历史失效语义；普通网格继续利用运动矢量，不重建场景。
        if staged.light_moved {
            self.core.reset_history();
        }
        Ok((staged.updated, rebuilt))
    }
    /// 多开时仅保留场景、加速结构和管线。缩小的是逐像素的历史/工作集，
    /// 不是文档画幅或实时质量；恢复后先按实际尺寸重建，再进行第一次采样。
    pub fn park_targets(&mut self) -> Result<()> {
        if !self.parked {
            self.core.resize(1, 1)?;
            self.parked = true;
        }
        Ok(())
    }
    pub fn parked(&self) -> bool {
        self.parked
    }
    pub fn update(&mut self, camera: Orbit, size: [u32; 2]) -> Result<()> {
        if self.parked || self.size != size || [self.core.w, self.core.h] != size {
            self.core.resize(size[0], size[1])?;
            self.size = size;
            self.parked = false;
        }
        let pose = (camera.eye(), camera.rotation());
        let lens = self.world.scene_camera().context("缺少当前相机")?;
        let fov_changed = lens.fov != camera.vertical_fov();
        let exposure = meter(camera.exposure());
        let metering_changed = lens.exposure != exposure;
        let changed = fov_changed || lens.near != camera.near_clip() || metering_changed;
        if changed {
            let mut lens = lens.clone();
            lens.fov = camera.vertical_fov();
            lens.near = camera.near_clip();
            lens.exposure = exposure;
            self.world.set_camera_desc(CAMERA, lens)?;
            // ThreeRT 的 view 更改只刷新着色参数；显影快照与 EXR 重放还需同步 post。
            self.world.changes.settings |= metering_changed;
        }
        if changed || pose != self.pose {
            if pose != self.pose {
                self.world
                    .set_transform(CAMERA, pose.0, pose.1, Vec3::ONE)?;
            }
            ensure!(
                !self.core.commit(&mut self.world)?,
                "unexpected rebuild on orbit"
            );
            // 大步滚轮和取景跳转容易在细轮廓留下上帧残影；平滑漫游保留时域累积。
            // 近裁变更由内核按实际提交值清历史，与宿主是否导航无关。
            if metering_changed
                || fov_changed
                || self.pose.1.angle_between(pose.1) > 0.08
                || self.pose.0.distance(pose.0) > camera.distance() * 0.045
            {
                self.core.reset_history();
            }
            self.pose = pose;
        }
        Ok(())
    }
    pub fn environment(&mut self, lighting: &crate::environment::Lighting) -> Result<bool> {
        lighting.apply(&mut self.world)?;
        self.core.set_background_ev(lighting.background_ev);
        let rebuilt = self.core.commit(&mut self.world)?;
        self.core.reset_history();
        Ok(rebuilt)
    }
    /// 底层设备读回诊断。成片保存不从可变的 Trace 取图。
    pub fn snapshot(&self) -> Result<image::RgbaImage> {
        ensure!(!self.parked, "光追已休眠，恢复视口后再截图");
        let mut pixels = self.core.read_bgra()?;
        for p in pixels.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        image::RgbaImage::from_raw(self.size[0], self.size[1], pixels)
            .context("invalid RT readback dimensions")
    }
}

#[cfg(test)]
#[path = "../tests/unit/trace.rs"]
mod tests;
