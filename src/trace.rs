//! Native ThreeRT scene with a studio sky and the same orbit as the preview.
use crate::camera::Orbit;
use crate::transforms::lights::Lamp;
use crate::light_rig::Distribution;
use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec3};
use serde_json::{from_value, json};
use std::path::Path;
use threert_render::{
    gpu::Gpu,
    live::LiveCore,
    world::{Kind, Settings, World},
};

const CAMERA: u32 = 1;
#[derive(bevy_ecs::prelude::Resource)]
struct ViewCamera {
    entity: bevy_ecs::entity::Entity,
    last: Orbit,
    last_world: glam::Mat4,
}
pub(crate) fn active_camera(w: &bevy_ecs::world::World) -> Option<bevy_ecs::entity::Entity> {
    w.get_resource::<ViewCamera>().map(|c| c.entity)
}
fn camera_frame(global: glam::Mat4) -> Result<(Vec3, Quat)> {
    let frame = light_frame(global).context("镜头需要右手世界坐标架")?;
    Ok((frame.w_axis.truncate(), Quat::from_mat4(&frame).normalize()))
}

/// 灯具只保存渲染身份。位置和方向始终使用与几何相同的 Node。
#[derive(bevy_ecs::component::Component)]
pub struct RigLight {
    object: u32,
    slot: Option<usize>,
}

fn bind_lights(
    ecs: &mut bevy_ecs::world::World,
    render: &World,
    ids: &[(u32, Distribution)],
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
    for (index, &(id, ref distribution)) in ids.iter().enumerate() {
        let o = render.objects.get(&id).context("灯具未安装")?;
        let local = glam::Mat4::from_rotation_translation(o.rotation, o.position);
        if let Some(&entity) = existing.get(&index) {
            ecs.get_mut::<RigLight>(entity).unwrap().object = id;
            if ecs.get::<crate::transforms::Parked>(entity).is_some(){continue;}
            // 同文档重建光追世界时，编辑后的 ECS 位姿优先于灯组初值。
            if ecs.get::<Node>(entity).context("灯具缺少变换")?.global != o.matrix.unwrap_or(local)
            {
                restore.push(entity);
            }
            continue;
        }
        let Kind::Light(source) = &o.kind else { anyhow::bail!("灯组中包含非灯光对象") };
        ecs.spawn((
            Lamp::new(source),
            distribution.clone(),
            Node {
                source_index: index,
                parent: None,
                local,
                global: local,
            },
            RigLight {
                object: id,
                slot: Some(index),
            },
            crate::native::Label(o.name.as_str().into()),
        ));
    }
    Ok(restore)
}
#[test]
fn photometric_node_motion() -> Result<()> {
    use crate::transforms::Transforms;
    use glam::Mat4;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("rig.json");
    std::fs::write(
        dir.path().join("wall.ies"),
        "IESNA:LM-63-2002\nTILT=NONE\n1 1000 1 3 3 1 2 0 0 0\n1 1 10\n0 90 180\n0 90 180\n100 25 0 100 50 0 100 75 0\n",
    )?;
    std::fs::write(
        &path,
        json!({"graph":[{"type":"PhotometricLight","profile":"wall.ies","translation":[1,2,3]}]})
            .to_string(),
    )?;
    let rig = crate::light_rig::Rig::open(&path, dir.path())?;
    let mut render = World::default();
    let ids = rig.install_with_ids(&mut render)?;
    let mut w = bevy_ecs::world::World::new();
    bind_lights(&mut w, &render, &ids)?;
    let e = w
        .query_filtered::<bevy_ecs::entity::Entity, bevy_ecs::prelude::With<RigLight>>()
        .single(&w)?;
    let bindings = crate::native::InstanceBindings {
        revision: 0,
        world: w.id(),
        ancestors: Default::default(),
        objects: Default::default(),
    };
    let t = Transforms;
    t.begin(&mut w, e)?;
    let m = Mat4::from_rotation_translation(Quat::from_rotation_y(1.), Vec3::X);
    let changed = t.preview(&mut w, m)?;
    t.commit(&mut w)?;
    assert_eq!(bindings.stage(&w, &changed, &mut render)?, 1);
    let obj = &render.objects[&ids[0].0];
    assert!(matches!(
        &obj.kind,
        Kind::Light(threert_render::desc::Light::Photometric { .. })
    ));
    assert_eq!(obj.matrix, Some(m));
    let mut fresh = World::default();
    let fresh_ids = rig.install_with_ids(&mut fresh)?;
    let restore = bind_lights(&mut w, &fresh, &fresh_ids)?;
    assert_eq!(restore, vec![e]);
    bindings.stage(&w, &restore, &mut fresh)?;
    assert_eq!(fresh.objects[&ids[0].0].matrix, Some(m));
    assert!(bind_lights(&mut w, &fresh, &fresh_ids)?.is_empty());
    let changed = t.undo(&mut w)?;
    bindings.stage(&w, &changed, &mut render)?;
    assert_eq!(render.objects[&ids[0].0].position, Vec3::new(1., 2., 3.));
    Ok(())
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
    pub fn attach_camera(&self, w: &mut bevy_ecs::world::World, cam: Orbit) {
        if active_camera(w).is_none() {
            let global = cam.world_matrix();
            let entity = w
                .spawn((
                    crate::scene::Node {
                        source_index: usize::MAX,
                        parent: None,
                        local: global,
                        global,
                    },
                    crate::native::Label("活动相机".into()),
                ))
                .id();
            w.insert_resource(ViewCamera {
                entity,
                last: cam,
                last_world: global,
            });
        }
    }
    pub fn navigation_changed(&self,w:&bevy_ecs::world::World,cam:Orbit)->bool{
        w.get_resource::<ViewCamera>().is_some_and(|c| c.last != cam)
    }
    pub fn navigation(&self, w: &mut bevy_ecs::world::World, cam: Orbit) -> Result<bool> {
        let Some(c) = w.get_resource::<ViewCamera>() else {
            return Ok(false);
        };
        if c.last == cam {
            return Ok(false);
        }
        let changed = c.last.world_matrix() != cam.world_matrix();
        // 只把导航旋转增量施加到线性基，保留实体的缩放及继承的剪切。
        let mut pose = c.last_world;
        if changed {
            if c.last.rotation() != cam.rotation() {
                let delta = cam.rotation() * c.last.rotation().conjugate();
                pose = glam::Mat4::from_quat(delta.normalize()) * pose;
            }
            pose.w_axis = cam.eye().extend(1.);
            self.navigate_leaf(w, c.entity, pose)?;
        }
        let mut state = w.resource_mut::<ViewCamera>();
        state.last = cam;
        if changed {
            state.last_world = pose;
        }
        Ok(changed)
    }
    /// 实体编辑后把世界刚性基交回导航器，焦距和轨道距离由镜头保留。
    pub fn pull_camera(&self, w: &mut bevy_ecs::world::World, cam: &mut Orbit) -> Result<bool> {
        let Some(id) = active_camera(w) else {
            return Ok(false);
        };
        let global = w
            .get::<crate::scene::Node>(id)
            .context("相机已删除")?
            .global;
        let mut state = w.resource_mut::<ViewCamera>();
        if state.last_world == global {
            return Ok(false);
        }
        let (eye, q) = camera_frame(global)?;
        *cam = cam.with_pose(eye, q, cam.distance())?;
        state.last = *cam;
        state.last_world = global;
        Ok(true)
    }
    pub fn transform_row(
        &self,
        w: &bevy_ecs::world::World,
        e: bevy_ecs::entity::Entity,
    ) -> Option<TransformRow> {
        let n = w.get::<crate::scene::Node>(e)?;
        let label = w.get::<crate::native::Label>(e);
        let kind = if active_camera(w) == Some(e) {
            "camera"
        } else if w.get::<RigLight>(e).is_some()
            || w.get::<crate::light_rig::Photometry>(e).is_some()
        {
            "light"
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
        ensure!(
            parent.is_none() || parent != active_camera(w),
            "活动相机是导航叶节点"
        );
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
        self.edit_local(w,e,next,sync)
    }
    pub(crate) fn edit_local<T>(&self,w:&mut bevy_ecs::world::World,e:bevy_ecs::entity::Entity,next:glam::Mat4,mut sync:impl FnMut(&bevy_ecs::world::World,&[bevy_ecs::entity::Entity])->Result<T>)->Result<T>{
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
    lights: Vec<(u32, Distribution)>,
    bindings: Option<crate::native::InstanceBindings>,
    pub core: LiveCore,
    pub world: World,
    size: [u32; 2],
    pose: (Vec3, Quat),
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

#[test]
fn native_preview_reuses_rt_pixels() -> Result<()> {
    let image = crate::texture::Texture::new(image::RgbaImage::new(2, 1))?;
    let (_, rt) = threert_render::scene::texture_image(&shared_texture(&image), Path::new(""))?;
    assert!(std::sync::Arc::ptr_eq(image.pixels(), &rt));
    Ok(())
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
impl crate::native::InstanceBindings {
    fn transform_kind(
        &self,
        id: bevy_ecs::entity::Entity,
        light: bool,
        cam: Option<bevy_ecs::entity::Entity>,
    ) -> Option<&'static str> {
        if cam == Some(id) {
            Some("camera")
        } else if light {
            Some("light")
        } else if self.objects.contains_key(&id) {
            Some("mesh")
        } else if self.ancestors.contains(&id) {
            Some("group")
        } else {
            None
        }
    }
    pub(crate) fn object_id(index: usize) -> anyhow::Result<u32> {
        Ok(u32::try_from(index)?
            .checked_add(4)
            .context("渲染对象编号已满")?)
    }
    pub(crate) fn stage(
        &self,
        source: &bevy_ecs::world::World,
        changed: &[bevy_ecs::entity::Entity],
        target: &mut threert_render::world::World,
    ) -> Result<usize> {
        ensure!(source.id() == self.world, "变换来自另一份文档");
        let mut pending = std::collections::HashMap::with_capacity(changed.len());
        for entity in changed {
            let node = source
                .get::<crate::scene::Node>(*entity)
                .context("失效的变换实体")?;
            if active_camera(source) == Some(*entity) {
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
            let m = if matches!(object.kind, Kind::Light(_)) {
                light_frame(node.global)?
            } else {
                node.global
            };
            if object.matrix != Some(m) {
                ensure!(m.is_finite() && m.inverse().is_finite(), "实例变换不可逆");
                pending.insert(id, m);
            }
        }
        // 同帧反复拖动只读取最终状态，所有实体校验通过后再通知 ThreeRT。
        for (&id, &m) in &pending {
            target.set_matrix(id, m)?;
        }
        Ok(pending.len())
    }
}
pub(crate) fn populate(w: &mut World, src: &Snapshot) -> Result<()> {
    use std::{collections::HashMap, sync::Arc};
    use threert_render::world::Geometry;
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
            let mut g = Geometry::default();
            let mut materials = Vec::<u32>::new();
            for p in mesh.0.iter() {
                let base = u32::try_from(g.positions.len() / 3)?;
                u32::try_from(g.positions.len() / 3 + p.positions.len())?;
                g.groups.push([
                    g.indices.len().try_into()?,
                    p.indices.len().try_into()?,
                    materials.len().try_into()?,
                ]);
                materials.push(p.material.context("缺少原生材质")?.try_into()?);
                g.positions.extend_from_slice(p.positions.as_flattened());
                g.normals.extend_from_slice(p.normals.as_flattened());
                // ThreeRT 原生网格按 V 向上接收，预览与原生资产按图片行序。
                g.uvs.extend(p.uv.iter().flat_map(|&[u, v]| [u, 1. - v]));
                g.indices.extend(p.indices.iter().map(|&i| base + i));
            }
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
    Rig(std::sync::Arc<crate::light_rig::Rig>, f32),
}
fn studio(
    uri: String,
    camera: Orbit,
    native: Option<&Snapshot>,
    light: Illumination,
) -> Result<(World, Vec<(u32,Distribution)>)> {
    let mut world = World::default();
    let mut lights = Vec::new();
    // 相机移动沿用同一套投影，近远面预留给缩放。
    let (_, far) = camera.planes();
    let lens = from_value(
        json!({"near":far*0.00001,"far":far*100.,"fov":camera.vertical_fov(),"exposure":{"mode":"manual","ev100":0}}),
    )?;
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
            2,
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
        Illumination::Studio => {
            world.set_environment(from_value(json!({
        "sky":{"type":"gradient","zenith":[0.8,0.88,1.0],"horizon":[1.0,0.97,0.94],"ground":[0.25,0.22,0.2],"intensity":0.8,"skyLightIntensity":1.0},
        "background":[0.055,0.066,0.086]
    }))?);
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
        let (mut world, lights) = studio(name.to_owned(), camera, native, light)?;
        let core = LiveCore::new(
            gpu,
            &world,
            assets,
            &threert_render::default_presets_dir(),
            size[0],
            size[1],
        )?;
        world.take_changes();
        Ok(Self {
            lights,
            bindings: native.map(|s| s.bindings.clone()),
            core,
            world,
            size,
            pose: (camera.eye(), camera.rotation()),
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
        let (mut world, lights) = studio(name.to_owned(), camera, native, light)?;
        self.core.set_background_ev(0.);
        self.core.open(&world, asset_root(path, native)?)?;
        world.take_changes();
        self.world = world;
        self.lights = lights;
        self.bindings = native.map(|s| s.bindings.clone());
        self.pose = (camera.eye(), camera.rotation());
        self.update(camera, size)
    }
    /// 导入线程返回后在文档所有者线程执行，后台光追保持无 ECS 锁。
    pub fn attach_camera(&mut self, w: &mut bevy_ecs::world::World, cam: Orbit) -> Result<()> {
        let b = self
            .bindings
            .get_or_insert_with(|| crate::native::InstanceBindings {
                revision: 0,
                world: w.id(),
                ancestors: Default::default(),
                objects: Default::default(),
            });
        ensure!(b.world == w.id(), "相机文档不匹配");
        crate::transforms::Transforms.attach_camera(w, cam);
        self.refresh_tree(w);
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
    /// 单灯修改只替换光源表项。避免为调光复制整个场景或重新读取 IES。
    pub fn sync_light(&mut self, ecs:&bevy_ecs::world::World, entity:bevy_ecs::entity::Entity) -> Result<bool> {
        ensure!(self.bindings.as_ref().is_some_and(|b| b.world==ecs.id()),"灯具文档不匹配");
        let object=ecs.get::<RigLight>(entity).context("灯具尚未绑定")?.object;
        let lamp=ecs.get::<Lamp>(entity).context("缺少灯光参数")?;
        let Kind::Light(light)=&self.world.objects.get(&object).context("灯具已移除")?.kind else {anyhow::bail!("渲染对象不是灯光")};
        let original=light.clone();
        self.world.set_light(object,lamp.output(&original)?)?;
        match self.core.commit(&mut self.world){
            Ok(rebuilt)=>{self.core.reset_history(); Ok(rebuilt)}
            Err(err)=>{
                self.world.set_light(object,original)?;
                self.core.commit(&mut self.world).with_context(||format!("灯光更新失败（{err:#}），恢复渲染状态也失败"))?;
                Err(err)
            }
        }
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
        self.commit_presence(ecs,self.world.clone(),false)
    }
    /// 子树的可见性和本次恢复时需要重绑的配光灯共用一次提交。
    pub fn sync_presence(&mut self,ecs:&mut bevy_ecs::world::World,ids:&[bevy_ecs::entity::Entity],present:bool)->Result<bool>{
        use crate::{light_rig::Photometry,scene::Node};
        if !ids.iter().any(|&id|ecs.get::<RigLight>(id).is_some() || ecs.get::<Photometry>(id).is_some() || ecs.get::<crate::scene::Geometry>(id).is_some()){return Ok(false);}
        let b=self.bindings.as_ref().context("当前资产缺少实体映射")?;
        ensure!(b.world==ecs.id(),"渲染绑定来自其他文档");
        let mut next=self.world.clone();
        let mut changed=false;
        for &entity in ids {
            let object=if let Some(light)=ecs.get::<RigLight>(entity){light.object}
                else if let Some(index)=b.objects.get(&entity){crate::native::InstanceBindings::object_id(*index)?}
                else{ensure!(ecs.get::<crate::scene::Geometry>(entity).is_none(),"几何绑定尚未完成"); continue};
            next.set_visible(object,present)?; changed=true;
            // 跨追加的恢复可能带回已移动的灯具，灯组快照只包含导入时的位姿。
            if present {let node=ecs.get::<Node>(entity).context("恢复时缺少变换")?;
                let matrix=if ecs.get::<RigLight>(entity).is_some(){light_frame(node.global)?}else{node.global};
                next.set_matrix(object,matrix)?;
            }
        }
        self.commit_presence(ecs,next,changed)
    }
    fn commit_presence(&mut self,ecs:&mut bevy_ecs::world::World,mut next:World,changed:bool)->Result<bool>{
        use crate::{light_rig::Photometry,native::Label,scene::Node};
        use bevy_ecs::prelude::{Entity,Without};
        let mut pending=ecs.query_filtered::<(Entity,&Node,&Label,&Photometry),Without<RigLight>>();
        let lights=pending.iter(ecs);
        let mut added = Vec::new();
        let mut id = next.objects.keys().next_back().copied().unwrap_or(0).max(3);
        for (entity, node, label, profile) in lights {
            id = id.checked_add(1).context("灯具编号耗尽")?;
            let pose = light_frame(node.global)?;
            next.set_object(
                id,
                label.0.to_string(),
                None,
                Kind::Light(ecs.get::<Lamp>(entity).context("配光灯缺少参数")?.output(&profile.light)?),
                true,
                false,
            )?;
            next.set_transform(
                id,
                pose.w_axis.truncate(),
                Quat::from_mat4(&pose).normalize(),
                Vec3::ONE,
            )?;
            added.push((entity, id));
        }
        if added.is_empty() && !changed {return Ok(false);}
        let rebuilt = self.core.commit(&mut next)?;
        self.world = next;
        self.core.reset_history();
        for (entity, object) in added {
            ecs.entity_mut(entity)
                .insert(RigLight { object, slot: None });
        }
        self.refresh_tree(ecs);
        Ok(rebuilt)
    }
    /// 仅移除运行时创建的光度灯。新场景和绑定在提交成功后一起发布，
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
        let light = self.world.objects.get(&object).context("光度灯渲染对象已移除")?;
        ensure!(
            matches!(light.kind, Kind::Light(threert_render::desc::Light::Photometric { .. })),
            "灯具绑定与渲染对象不匹配"
        );
        let mut next = self.world.clone();
        ensure!(next.remove(object) == [object], "不能连带移除其他渲染对象");
        let rebuilt = self.core.commit(&mut next)?;
        self.world = next;
        self.core.reset_history();
        ecs.entity_mut(id).remove::<RigLight>();
        self.refresh_tree(ecs);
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
        if self.lights.is_empty() {
            return self.restore_visibility(ecs);
        }
        let bindings = self
            .bindings
            .get_or_insert_with(|| crate::native::InstanceBindings {
                revision: 0,
                world: ecs.id(),
                ancestors: Default::default(),
                objects: Default::default(),
            });
        ensure!(bindings.world == ecs.id(), "灯组与文档不匹配");
        let restore = bind_lights(ecs, &self.world, &self.lights)?;
        self.refresh_tree(ecs);
        if !restore.is_empty() {
            self.sync_transforms(ecs, &restore)?;
        }
        // 追加模型会从原灯组重新生成光源。包括停放的灯，恢复其参数后再恢复可见性。
        let mut edited=false;
        for (binding,lamp) in ecs.query_filtered::<(&RigLight,&Lamp),bevy_ecs::query::Allow<bevy_ecs::entity_disabling::Disabled>>().iter(ecs) {
            if binding.slot.is_none() || !lamp.changed() {continue;}
            let Kind::Light(source)=&self.world.objects.get(&binding.object).context("新场景缺少启动灯具")?.kind else {anyhow::bail!("新场景灯具类型错误")};
            self.world.set_light(binding.object,lamp.output(source)?)?;
            edited=true;
        }
        if edited { self.core.commit(&mut self.world)?; }
        self.restore_visibility(ecs)
    }
    fn restore_visibility(&mut self,ecs:&mut bevy_ecs::world::World)->Result<()> {
        use bevy_ecs::{entity_disabling::Disabled,prelude::{With,Entity}};
        let hidden=ecs.query_filtered::<Entity,(With<Disabled>,With<crate::transforms::Parked>)>().iter(ecs).collect::<Vec<_>>();
        if !hidden.is_empty(){self.sync_presence(ecs,&hidden,false)?;}
        Ok(())
    }
    /// 单选、属性刷新直接读组件；分页仅用于外部枚举。
    pub fn transform_row(
        &self,
        w: &bevy_ecs::world::World,
        e: bevy_ecs::entity::Entity,
    ) -> Option<TransformRow> {
        let b = self.bindings.as_ref()?;
        if b.world != w.id() {
            return None;
        }
        let n = w.get::<crate::scene::Node>(e)?;
        let label = w.get::<crate::native::Label>(e);
        let kind = b.transform_kind(e, w.get::<RigLight>(e).is_some(), active_camera(w))?;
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
    /// 字符串句柄保留实体代次，不经过 JSON 浮点数。仅列出本次渲染实际绑定的节点。
    pub fn transform_page(
        &self,
        w: &mut bevy_ecs::world::World,
        offset: usize,
    ) -> Result<Vec<TransformRow>> {
        use crate::{native::Label, scene::Node};
        use bevy_ecs::entity::Entity;
        let Some(b) = &self.bindings else {
            return Ok(Vec::new());
        };
        ensure!(w.id() == b.world, "文档已切换");
        let cam = active_camera(w);
        Ok(
            w.query::<(Entity, &Node, Option<&Label>, Option<&RigLight>)>()
                .iter(w)
                .filter_map(|(e, n, label, light)| {
                    Some((e, n, label, b.transform_kind(e, light.is_some(), cam)?))
                })
                .skip(offset)
                .take(129)
                .map(|(e, n, label, kind)| TransformRow {
                    parent: n.parent.map(|p| p.to_bits().to_string()),
                    entity: e.to_bits().to_string(),
                    name: label.map(|l| l.0.to_string()),
                    kind,
                    position: n.local.w_axis.truncate().to_array(),
                    world_position: n.global.w_axis.truncate().to_array(),
                    local_matrix: n.local.to_cols_array(),
                })
                .collect(),
        )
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
        handles
            .iter()
            .map(|s| {
                let id =
                    bevy_ecs::entity::Entity::try_from_bits(s.parse()?).context("无效实体句柄")?;
                ensure!(
                    b.transform_kind(id, w.get::<RigLight>(id).is_some(), active_camera(w))
                        .is_some(),
                    "实体未绑定"
                );
                Ok(id)
            })
            .collect()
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
        let resolve = |s: &str| -> Result<_> {
            let id = bevy_ecs::entity::Entity::try_from_bits(s.parse()?).context("无效实体句柄")?;
            ensure!(
                b.transform_kind(id, w.get::<RigLight>(id).is_some(), active_camera(w))
                    .is_some(),
                "实体未绑定"
            );
            Ok(id)
        };
        let id = resolve(handle)?;
        let parent = parent.map(resolve).transpose()?;
        ensure!(
            parent.is_none() || parent != active_camera(w),
            "活动相机是导航叶节点"
        );
        api.reparent(w, id, parent)?;
        self.refresh_tree(w);
        Ok(())
    }
    fn refresh_tree(&mut self, w: &bevy_ecs::world::World) {
        let Some(b) = self.bindings.as_mut() else {
            return;
        };
        let rev = w
            .get_resource::<crate::transforms::HierarchyRevision>()
            .map_or(0, |r| r.0);
        if w.id() != b.world || rev == b.revision {
            return;
        }
        let lights = w.try_query::<(bevy_ecs::entity::Entity, &RigLight)>();
        let mut lights = lights;
        let ids = lights.iter_mut().flat_map(|q| q.iter(w).map(|(id, _)| id));
        b.ancestors = std::sync::Arc::new(crate::native::ancestors(
            w,
            b.objects.keys().copied().chain(ids).chain(active_camera(w)),
        ));
        b.revision = rev;
    }
    pub fn edit_entity(
        &mut self,
        api: &crate::transforms::Transforms,
        w: &mut bevy_ecs::world::World,
        handle: &str,
        edit: crate::transforms::PoseEdit,
    ) -> Result<(usize, bool)> {
        let b = self.bindings.as_ref().context("场景缺少实体绑定")?;
        let e = bevy_ecs::entity::Entity::try_from_bits(handle.parse()?).context("无效实体句柄")?;
        ensure!(
            w.id() == b.world
                && b.transform_kind(e, w.get::<RigLight>(e).is_some(), active_camera(w))
                    .is_some(),
            "实体未绑定"
        );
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
        self.refresh_tree(source);
        let bindings = self.bindings.as_ref().context("当前资产缺少原生实体映射")?;
        let count = bindings.stage(source, changed, &mut self.world)?;
        let rebuilt = count > 0 && self.core.commit(&mut self.world)?;
        Ok((count, rebuilt))
    }
    pub fn update(&mut self, camera: Orbit, size: [u32; 2]) -> Result<()> {
        if self.size != size {
            self.core.resize(size[0], size[1])?;
            self.size = size;
        }
        let pose = (camera.eye(), camera.rotation());
        let lens = self.world.scene_camera().context("缺少当前相机")?;
        let changed = lens.fov != camera.vertical_fov();
        if changed {
            let mut lens = lens.clone();
            lens.fov = camera.vertical_fov();
            self.world.set_camera_desc(CAMERA, lens)?;
        }
        if changed || pose != self.pose {
            self.world
                .set_transform(CAMERA, pose.0, pose.1, Vec3::ONE)?;
            ensure!(
                !self.core.commit(&mut self.world)?,
                "unexpected rebuild on orbit"
            );
            // 大步滚轮和取景跳转容易在细轮廓留下上帧残影；平滑漫游保留时域累积。
            if changed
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
    /// 保存当前实时重建的线性 HDR，不混入菜单、显示映射或神经增强结果。
    pub fn save_live_hdr(&self, path: &Path) -> Result<()> {
        let pixels = self.core.read_hdr()?;
        anyhow::ensure!(pixels.iter().all(|v| v.is_finite()), "光追帧存在非有限值");
        let img = image::Rgb32FImage::from_raw(self.size[0], self.size[1], pixels)
            .context("光追帧尺寸不匹配")?;
        // 临时文件留在同一卷，仅在完整编码成功后发布，不覆盖已有作品。
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("缺少目标目录")?)?;
        image::DynamicImage::ImageRgb32F(img)
            .write_to(tmp.as_file_mut(), image::ImageFormat::OpenExr)?;
        tmp.persist_noclobber(path)?;
        Ok(())
    }
    pub fn snapshot(&self) -> Result<image::RgbaImage> {
        let mut pixels = self.core.read_bgra()?;
        for p in pixels.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        image::RgbaImage::from_raw(self.size[0], self.size[1], pixels)
            .context("invalid RT readback dimensions")
    }
}
