//! 计划只描述图像，不含目的地、格式、刷新频率和预算。
use anyhow::{Result, ensure};
use bevy_ecs::world::{World, WorldId};
use rayweft_view::{
    camera::{ExposureMode, Orbit},
    clipping::Visibility,
    scene::Document,
    trace::Trace,
};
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
    // 元数据仍记录实际生效的方法；派生场景还需原始偏好及候选顺序。
    #[serde(skip)]
    requested: threert_render::live::Reconstruction,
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
            requested: core.requested_reconstruction().clone(),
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

/// 姿态和可见性一起冻结。实体号只在所属文档有效，不把文档借用带入任务。
#[derive(Clone, PartialEq)]
pub(crate) struct FrozenView {
    pub camera: Orbit,
    pub world: WorldId,
    pub clips: Option<Visibility>,
    pub caps: rayweft_view::clipping::section::Caps,
    // 有值表示本次摄影场景已经从裁后几何构建，不可再次在首段按浮点边界裁一次。
    pub physical: Option<rayweft_view::native::SliceStats>,
}

impl FrozenView {
    pub fn current(world: &World, camera: Orbit) -> Result<Self> {
        Self::capture(world, camera, world.get_resource::<Visibility>().cloned())
    }

    pub fn selected(document: &mut Document, camera: Orbit, shot: Option<usize>) -> Result<Self> {
        let clips = document.shot_visibility(shot)?;
        Self::capture(&document.world, camera, clips)
    }

    fn capture(world: &World, camera: Orbit, clips: Option<Visibility>) -> Result<Self> {
        // 无框但有显示隐藏也必须冻结；is_empty() 只表示没有裁剪框。
        let clips = clips.filter(|v| !v.is_empty() || !v.hidden_ids().is_empty());
        let caps = clips
            .as_ref()
            .map(|v| v.caps(world))
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            camera,
            world: world.id(),
            physical: None,
            clips,
            caps,
        })
    }

    pub fn clip_count(&self) -> usize {
        self.clips.as_ref().map_or(0, Visibility::len)
    }

    /// 冻结机位下按显示状态隐藏的实体数（含灯具）；与裁剪框数量正交。
    pub fn hidden_count(&self) -> usize {
        self.clips.as_ref().map_or(0, |v| v.hidden_ids().len())
    }

    pub fn sync(&self, trace: &mut rayweft_view::trace::Trace) -> Result<bool> {
        let mut rebuilt = trace.sync_caps(self.world, &self.caps, self.physical.is_some())?;
        if self.physical.is_some() {
            // 几何已在独立世界按框切好；显示隐藏仍作用于未切几何和灯具，不重复套用主光裁剪。
            rebuilt |= trace.sync_hidden(self.world, self.clips.as_ref())?;
        } else {
            rebuilt |= trace.sync_camera_clips(self.world, self.clips.as_ref())?;
        }
        Ok(rebuilt)
    }
}

#[derive(Clone)]
pub(crate) struct RenderPlan {
    pub(super) scene: u64,
    pub view: FrozenView,
    pub size: [u32; 2],
    pub(super) profile: Profile,
    // 预览或上一个机位的配置只作模板；首次提交前绑定目标镜头。
    retarget_optics: bool,
    pub(super) metered_ev100: Option<f32>,
}

impl RenderPlan {
    pub(super) fn new(scene: u64, view: FrozenView, size: [u32; 2], profile: Profile) -> Self {
        Self {
            scene,
            view,
            size,
            profile,
            retarget_optics: false,
            metered_ev100: None,
        }
    }

    pub fn retarget(&self, view: FrozenView, size: [u32; 2]) -> Self {
        Self {
            retarget_optics: self.retarget_optics
                || self.metered_ev100.is_some()
                || view.camera.exposure() != self.view.camera.exposure(),
            metered_ev100: None,
            view,
            size,
            ..self.clone()
        }
    }

    /// 曝光锁只属于当前成片；不改文档、书签和回执里的原始自动模式。
    pub fn capture_camera(&self) -> Result<Orbit> {
        let camera = self.view.camera;
        let Some(ev100) = self.metered_ev100 else {
            return Ok(camera);
        };
        camera.with_exposure(rayweft_view::camera::Exposure {
            mode: ExposureMode::Manual,
            ev100,
            ..camera.exposure()
        })
    }

    /// 场景、裁剪、材质与镜头都已提交。整幅和分页用同一全画幅先导，
    /// 曝光锁定后才启动正式帧计数；增强、不同网格与逆序复核均复用该值。
    pub fn prepare_exposure(&mut self, trace: &mut Trace, paged: bool) -> Result<()> {
        if self.retarget_optics {
            self.profile.optics = trace.core.display_profile().clone();
            self.retarget_optics = false;
        }
        if self.view.camera.exposure().mode != ExposureMode::Auto || self.metered_ev100.is_some() {
            return Ok(());
        }
        ensure!(
            self.profile.optics.fixed_exposure().is_none(),
            "未启用目标机位自动测光"
        );
        let pilot = super::pilot_size(self.size);
        trace.update(self.view.camera, pilot)?;
        trace.core.reset_history();
        let mut valid = false;
        trace.core.render_with_inputs(1, None, |_, frame| {
            valid = frame.automatic && !frame.reconstruction_failed;
        });
        ensure!(valid, "全画幅自动测光失败");
        self.metered_ev100 = Some(trace.core.read_ev100()?);
        trace.update(
            self.capture_camera()?,
            if paged { pilot } else { self.size },
        )?;
        self.profile.optics = trace.core.display_profile().clone();
        ensure!(
            self.profile.optics.fixed_exposure().is_some(),
            "未能锁定全画幅曝光"
        );
        Ok(())
    }

    /// 新核心只复用积分参数，不移植像素、光照缓存或运动历史。相机和后期由
    /// 冻结世界建立；不可直接覆盖的设备/显影参数，在交付前用完整配置核对。
    pub(crate) fn configure_scene(&self, core: &mut LiveCore) -> Result<()> {
        let p = &self.profile;
        core.bounces = p.bounces;
        core.fast_bounce = p.fast_bounce;
        core.sample_interfaces = p.interfaces;
        core.transmission_budget = p.transmission;
        core.adaptive_cache = p.adaptive_cache;
        core.adaptive_guides = p.adaptive_guides;
        core.adaptive_direct = p.adaptive_direct;
        core.adaptive_indirect = p.adaptive_indirect;
        core.adaptive_finish = p.adaptive_finish;
        core.light_reuse = p.direct_reuse;
        core.indirect_reuse = p.indirect_reuse;
        core.fuse_passes = p.fuse_passes;
        core.g.approx = p.approximation;
        core.fixed_dt = p.fixed_dt;
        core.set_scale(if p.dynamic_res { 0. } else { p.render_scale });
        core.render_scale = p.render_scale;
        core.set_reconstruction(p.requested.clone());
        // ThreeRT 在第一次实际提交时才选择重建实现。默认实现相同则不多跑一帧。
        if core.reconstruction().name() != p.reconstruction {
            let mut ready = false;
            core.render_with_inputs(1, None, |_, f| ready = !f.reconstruction_failed);
            ensure!(ready, "摄影场景重建初始化失败");
            core.reset_history();
        }
        let mut expected = p.clone();
        if self.retarget_optics {
            // 独立裁剪世界已从目标机位建场，原模板仍是上一机位的曝光。
            expected.optics = core.display_profile().clone();
        }
        ensure!(
            Profile::capture(core, p.display_provider)? == expected,
            "摄影场景无法复现预览的积分、重建或显影配置"
        );
        Ok(())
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
        } else if self.view.world != next.view.world
            || self.view.clips != next.view.clips
            || self.view.caps != next.view.caps
            || self.view.physical != next.view.physical
        {
            Some("clips")
        } else if self.view.camera != next.view.camera {
            Some("camera")
        } else {
            None
        }
    }

    pub(super) fn describe(&self) -> serde_json::Value {
        let camera = self.view.camera;
        serde_json::json!({
            "camera_clip_count":self.view.clip_count(),
            "hidden_entities":self.view.hidden_count(),
            "section_caps":self.view.caps.0.len(),"physical_clips":self.view.physical.is_some(), "physical_slice":self.view.physical,
            "scene": self.scene, "size": self.size, "profile":self.profile,
            "eye":camera.eye().to_array(), "rotation":camera.rotation().to_array(),
            "vertical_fov":camera.vertical_fov(), "orbit_distance":camera.distance(),
            "near_clip":camera.near_clip(),
            "camera_exposure":camera.exposure(), "metered_ev100":self.metered_ev100,
        })
    }
}
