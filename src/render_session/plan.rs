//! 计划只描述图像，不含目的地、格式、刷新频率和预算。
use anyhow::{Result, ensure};
use rayweft_view::camera::Orbit;
use serde::Serialize;
use threert_render::live::LiveCore;

#[derive(Clone, PartialEq, Serialize)]
pub(super) struct Profile {
    seed: u32,
    bounces: u32,
    fast_bounce: bool,
    interfaces: bool,
    transmission: u8,
    pub(super) cache: bool,
    adaptive_cache: bool,
    adaptive_guides: bool,
    adaptive_direct: bool,
    adaptive_indirect: bool,
    adaptive_finish: bool,
    direct_reuse: bool,
    indirect_reuse: bool,
    fuse_passes: bool,
    render_scale: f32,
    dynamic_res: bool,
    approximation: u32,
    reconstruction: String,
    pub(super) progressive_sensor: bool,
    pub(super) display_provider: Option<&'static str>,
    display_transform: &'static str,
    pub(super) optics: threert_render::live::DisplayProfile,
    fixed_dt: Option<f32>,
}

impl Profile {
    pub(super) fn capture(core: &LiveCore, provider: Option<&'static str>) -> Result<Self> {
        ensure!(
            !core.path_film && core.view_mode == 0,
            "诊断信号不能作为视觉成片"
        );
        Ok(Self {
            seed: threert_render::rng_seed(),
            bounces: core.bounces,
            fast_bounce: core.fast_bounce,
            interfaces: core.sample_interfaces,
            transmission: core.transmission_budget,
            cache: core.has_film_cache(),
            adaptive_cache: core.adaptive_cache,
            adaptive_guides: core.adaptive_guides,
            adaptive_direct: core.adaptive_direct,
            adaptive_indirect: core.adaptive_indirect,
            adaptive_finish: core.adaptive_finish,
            direct_reuse: core.light_reuse,
            indirect_reuse: core.indirect_reuse,
            fuse_passes: core.fuse_passes,
            render_scale: core.render_scale,
            dynamic_res: core.dynamic_res,
            approximation: core.g.approx,
            reconstruction: core.reconstruction().name().into(),
            progressive_sensor: provider.is_none(),
            display_provider: provider,
            display_transform: if provider.is_some() {
                "provider-display-srgb8"
            } else {
                "ThreeRT/post_optics+LUT/srgb8"
            },
            optics: core.display_profile().clone(),
            fixed_dt: core.fixed_dt,
        })
    }
}

#[derive(Clone)]
pub(crate) struct RenderPlan {
    pub(super) scene: u64,
    pub camera: Orbit,
    pub size: [u32; 2],
    pub(super) profile: Profile,
}

impl RenderPlan {
    pub(super) fn new(scene: u64, camera: Orbit, size: [u32; 2], profile: Profile) -> Self {
        Self {
            scene,
            camera,
            size,
            profile,
        }
    }

    pub fn retarget(&self, camera: Orbit, size: [u32; 2]) -> Self {
        Self {
            camera,
            size,
            ..self.clone()
        }
    }

    pub fn enhanced(&self) -> bool {
        self.profile.display_provider.is_some()
    }

    pub fn require_linear(&self) -> Result<()> {
        ensure!(
            !self.enhanced(),
            "增强插件仅提供已映射的显示成片，不能写作线性 HDR。请关闭增强并重新预览"
        );
        ensure!(
            self.profile.optics.supports_replay(),
            "自定义后期依赖额外输入，单份 EXR 无法重放。请仅保存 PNG 或调整后期并重新预览"
        );
        Ok(())
    }

    pub(super) fn transition(&self, next: &Self) -> Option<&'static str> {
        if self.scene != next.scene {
            Some("scene")
        } else if self.size != next.size {
            Some("extent")
        } else if self.profile != next.profile {
            Some("profile")
        } else if self.camera != next.camera {
            Some("camera")
        } else {
            None
        }
    }

    pub(super) fn describe(&self) -> serde_json::Value {
        serde_json::json!({
            "scene": self.scene, "size": self.size, "profile":self.profile,
            "eye":self.camera.eye().to_array(), "rotation":self.camera.rotation().to_array(),
            "vertical_fov":self.camera.vertical_fov(), "orbit_distance":self.camera.distance(),
            "near_clip":self.camera.near_clip(),
        })
    }
}
