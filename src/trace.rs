//! Native ThreeRT scene with a studio sky and the same orbit as the preview.
use crate::camera::Orbit;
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

pub struct Trace {
    pub core: LiveCore,
    world: World,
    size: [u32; 2],
    pose: (Vec3, Quat),
}

fn studio(uri: String, camera: Orbit) -> Result<World> {
    let mut world = World::default();
    // 相机移动沿用同一套投影，近远面预留给缩放。
    let (_, far) = camera.planes();
    let lens = from_value(
        json!({"near":far*0.00001,"far":far*100.,"fov":Orbit::FOV,"exposure":{"mode":"manual","ev100":0}}),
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
    world.set_settings(Settings {
        camera: Some(CAMERA),
        ..Default::default()
    });
    Ok(world)
}
impl Trace {
    /// 调用前由 Document 验证自包含 GLB；上游从同一资产路径读取材质。
    pub fn open(gpu: Gpu, path: &Path, camera: Orbit, size: [u32; 2]) -> Result<Self> {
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
        let assets = path.parent().context("GLB parent")?;
        let mut world = studio(name.to_owned(), camera)?;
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
            core,
            world,
            size,
            pose: (camera.eye(), camera.rotation()),
        })
    }
    pub fn reopen(&mut self, path: &Path, camera: Orbit, size: [u32; 2]) -> Result<()> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("GLB file name")?;
        let mut world = studio(name.to_owned(), camera)?;
        self.core.set_background_ev(0.);
        self.core
            .open(&world, path.parent().context("GLB parent")?)?;
        world.take_changes();
        self.world = world;
        self.pose = (camera.eye(), camera.rotation());
        self.update(camera, size)
    }
    pub fn update(&mut self, camera: Orbit, size: [u32; 2]) -> Result<()> {
        if self.size != size {
            self.core.resize(size[0], size[1])?;
            self.size = size;
        }
        let pose = (camera.eye(), camera.rotation());
        if pose != self.pose {
            self.world
                .set_transform(CAMERA, pose.0, pose.1, Vec3::ONE)?;
            ensure!(
                !self.core.commit(&mut self.world)?,
                "unexpected rebuild on orbit"
            );
            // 大步滚轮和取景跳转容易在细轮廓留下上帧残影；平滑漫游保留时域累积。
            if self.pose.1.angle_between(pose.1) > 0.08
                || self.pose.0.distance(pose.0) > camera.distance() * 0.045
            {
                self.core.reset_history();
            }
            self.pose = pose;
        }
        Ok(())
    }
    pub fn environment(&mut self, lighting: &crate::environment::Lighting) -> Result<()> {
        lighting.apply(&mut self.world)?;
        self.core.set_background_ev(lighting.background_ev);
        self.core.commit(&mut self.world)?;
        self.core.reset_history();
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
