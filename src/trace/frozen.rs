//! 冻结场景属于整个批次，求值结果只属于一张。两种入口共用切分、材质与建场顺序。
//! 不克隆编辑世界或回放 ECS 命令；共享资产保活到最后一次建场。
use super::{Gpu, Illumination, Kind, Orbit, Snapshot, Trace, World};
use crate::{clipping::Visibility, materials, native::SliceStats, scene::Document};
use anyhow::{Context, Result, ensure};
use bevy_ecs::world::WorldId;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use threert_render::{
    desc::{Environment, Sky},
    scene::HostModel,
    world::{Object, Texture},
};

/// 这里的灯已经经过父子传播、调光、配光导入及可见性提交。不能重新安装启动灯组。
pub struct CapturedLighting {
    lamps: Vec<(u32, Object, glam::Mat4)>,
    sky: Environment,
    map: Option<(u32, Texture)>,
    pub(super) background_ev: f32,
}

impl CapturedLighting {
    fn capture(trace: &Trace) -> Result<Self> {
        let w = &trace.world;
        let map = if let Sky::Hdri { texture, .. } = &w.environment.sky {
            Some((
                *texture,
                w.textures.get(texture).context("天球缺少纹理")?.clone(),
            ))
        } else {
            None
        };
        let lamps = w
            .objects
            .iter()
            .filter(|(id, o)| matches!(o.kind, Kind::Light(_)) && w.shown(**id))
            .map(|(&id, o)| (id, o.clone(), w.world_matrix(id)))
            .collect();
        Ok(Self {
            lamps,
            map,
            sky: w.environment.clone(),
            background_ev: trace.core.background_ev(),
        })
    }

    pub(super) fn install(&self, w: &mut World) -> Result<()> {
        if let Some((id, texture)) = &self.map {
            w.set_texture(*id, texture.clone())?;
        }
        w.set_environment(self.sky.clone());
        // 槽位 3 留给环境主灯，其他灯按冻结顺序排在裁后几何后面。
        let mut last = w.objects.keys().next_back().copied().unwrap_or(0).max(3);
        for (old, lamp, matrix) in &self.lamps {
            let id = if *old == 3 {
                3
            } else {
                last = last.checked_add(1).context("灯具编号耗尽")?;
                last
            };
            w.set_object(
                id,
                lamp.name.clone(),
                None,
                lamp.kind.clone(),
                lamp.cast_shadow,
                lamp.movable,
            )?;
            w.set_matrix(id, *matrix)?;
            w.set_power(id, lamp.power)?;
        }
        Ok(())
    }
}

pub struct FrozenScene {
    world: WorldId,
    native: Option<Snapshot>,
    recipes: materials::Recipes,
    material_count: Option<usize>,
    light: Illumination,
    path: PathBuf,
    registered: Option<Arc<HostModel>>,
}

/// CPU 阶段独立，允许无窗口任务在几何求值成功后再取设备。
pub struct EvaluatedScene<'a> {
    source: &'a FrozenScene,
    native: Option<Snapshot>,
    stats: Option<SliceStats>,
}

impl Trace {
    pub fn freeze_scene(&self, doc: &mut Document, path: &Path) -> Result<FrozenScene> {
        if let Some(b) = &self.bindings {
            ensure!(b.world == doc.world.id(), "光照和摄影文档不一致");
        }
        let mut native = doc.active_snapshot();
        if let Some(src) = &mut native {
            src.surfaces.clone_from(&self.surface_overrides);
        }
        let light = Illumination::Captured(Arc::new(CapturedLighting::capture(self)?));
        FrozenScene::new(doc, path, native, light)
    }
}

impl FrozenScene {
    pub fn new(
        doc: &Document,
        path: &Path,
        native: Option<Snapshot>,
        light: Illumination,
    ) -> Result<Self> {
        let world = doc.world.id();
        // 只替换默认影棚。显式标定、启动灯组和从视口冻结的实景各自拥有完整照明。
        let light = match light {
            Illumination::Studio => doc
                .world
                .get_resource::<crate::environment::Lighting>()
                .cloned()
                .map(|sky| Illumination::Environment(sky, None))
                .unwrap_or_default(),
            explicit => explicit,
        };
        if let Some(src) = &native {
            ensure!(src.bindings.world == world, "网格和材质来自不同文档");
        }
        Ok(Self {
            world,
            recipes: materials::freeze(&doc.world, native.as_ref())?,
            native,
            material_count: doc
                .world
                .get_resource::<crate::append::MaterialCount>()
                .map(|c| c.0),
            light,
            path: path.to_owned(),
            registered: doc.render_asset.clone(),
        })
    }

    /// 成片回执从实际冻结的来源生成，不能把已被命令覆盖的文档天球报成已使用。
    pub fn environment(&self) -> Option<&crate::environment::Lighting> {
        match &self.light {
            Illumination::Environment(sky, _) => Some(sky),
            _ => None,
        }
    }

    pub fn evaluate(
        &self,
        world: WorldId,
        physical: bool,
        clips: Option<&Visibility>,
        stop: &AtomicBool,
    ) -> Result<EvaluatedScene<'_>> {
        ensure!(world == self.world, "机位和冻结场景来自不同文档");
        ensure!(!stop.load(Ordering::Relaxed), "已取消");
        // 显式空名单与未启用框都是真实模式的合法整场，不能沿用上一张的几何。
        let (native, stats) = if let Some(clips) = clips.filter(|c| physical && !c.is_empty()) {
            let src = self
                .native
                .as_ref()
                .context("该资产没有逐实例网格，不能使用真实裁剪")?;
            let (derived, stats) = src.slice_frozen(clips, &self.recipes, stop)?;
            (Some(derived), Some(stats))
        } else {
            (self.native.clone(), physical.then(SliceStats::default))
        };
        Ok(EvaluatedScene {
            source: self,
            native,
            stats,
        })
    }
}

impl EvaluatedScene<'_> {
    /// 只有 GPU 场景和配方都绑定成功才一起交付光追世界及模式标记。
    pub fn open(
        self,
        gpu: Gpu,
        camera: Orbit,
        size: [u32; 2],
        stop: &AtomicBool,
    ) -> Result<(Trace, Option<SliceStats>)> {
        self.open_with_caps(gpu, camera, size, stop, &Default::default())
    }

    /// 先安装派生几何再绑定文档材质；后者的 GPU 槽位在结构重建前后并不稳定。
    pub fn open_with_caps(
        self,
        gpu: Gpu,
        camera: Orbit,
        size: [u32; 2],
        stop: &AtomicBool,
        caps: &crate::clipping::section::Caps,
    ) -> Result<(Trace, Option<SliceStats>)> {
        ensure!(!stop.load(Ordering::Relaxed), "已取消");
        let src = self.source;
        let path = src
            .registered
            .as_ref()
            .map_or(src.path.as_path(), |a| Path::new(a.uri()));
        let native = self.native.as_ref();
        let mut trace = Trace::open_lit(gpu, path, camera, size, native, src.light.clone())?;
        ensure!(!stop.load(Ordering::Relaxed), "已取消");
        trace.sync_caps(src.world, caps, self.stats.is_some())?;
        materials::bind_frozen(&mut trace, native, src.material_count, &src.recipes)?;
        if let Some(s) = self.stats
            && s.open_transmission_instances > 0
        {
            eprintln!(
                "真实裁剪：{} 个实例的非薄壁透射面被切开；已放置的截面材质参与求交，但不自动修复介质边界。",
                s.open_transmission_instances
            );
        }
        Ok((trace, self.stats))
    }
}
