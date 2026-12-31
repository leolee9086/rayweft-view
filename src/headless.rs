//! 离屏任务宿主。模型和写入根目录由启动者指定，不让 MCP 客户端任意选择文件系统路径。
//! 默认输出与视口共用成片会话；显式路径统计只产生诊断数据，不输出视觉成片。
mod visual;

use crate::render_session::{
    DisplayState, FrozenView, Paging, RenderSession, Request as RenderRequest, pilot_size,
};
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, PreparedPlugin};
use cordis_commands::{CommandPlugin, Commands, Output};
use rayweft_render_device_api::DeviceProvider;
use rayweft_view::{camera::Orbit, environment::Lighting, import::Importers, trace::FrozenScene};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use threert_render::gpu::Gpu;
/// 窗口与无窗口标定复用同一显式表面映射，绝不按名称猜材质类型。
pub(crate) fn apply_surfaces(
    native: &mut Option<rayweft_view::native::Snapshot>,
    bindings: &[SurfaceBinding],
) -> Result<()> {
    for s in bindings {
        native.as_mut().context("需要原生材质表")?.set_surface(
            s.id,
            &s.expected_name,
            rayweft_material_api::Settings {
                base: s.base,
                metal: s.metal,
                rough: s.rough,
                transmission: s.transmission,
                ior: s.ior,
                thin: s.thin,
                double: s.double,
                emission: s.emission,
                intensity: s.intensity,
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[derive(serde::Serialize)]
pub(crate) struct SurfaceBinding {
    id: usize,
    expected_name: String,
    base: [f32; 4],
    metal: f32,
    rough: f32,
    transmission: f32,
    ior: f32,
    thin: bool,
    double: bool,
    /// 线性发射色，缺省为黑色以兼容已有标定输入。
    #[serde(default)]
    emission: [f32; 3],
    /// 发射强度乘数；默认关闭。
    #[serde(default)]
    intensity: f32,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Request {
    /// 新建子目录名，拒绝覆盖。
    name: String,
    width: u32,
    /// 成片工作窗边长；省略时大画幅自动分页。只有样本诊断输出 tiled EXR。
    tile: Option<u32>,
    #[serde(default)]
    reverse_tiles: bool,
    /// 先导帧覆盖全视场，仅训练世界缓存；生产阶段使用只读快照。
    #[serde(default)]
    cache_pilot: u32,
    /// 保存并逐位比较先导冻结时和每遍生产后的键与归并值。
    #[serde(default)]
    cache_audit: bool,
    /// 另存最后一个先导样本的延迟队列。需要显式缓存检查。
    #[serde(default)]
    cache_queue: bool,
    /// 在同一份只读世界缓存下反转积分窗顺序。原生对照 HDR 和显示，增强只抽查显示 RGB。
    #[serde(default)]
    verify_order: bool,
    /// 在同一份世界快照下改用另一积分块宽。增强对照抽查两遍积分与增强交界及内部。
    compare_tile: Option<u32>,
    /// 每侧额外追踪的真实邻域。只写回内部，不混合重复像素。
    #[serde(default)]
    halo: u32,
    height: u32,
    /// 可选帧数上限。未设置时间与帧数时默认 64 帧。
    frames: Option<u32>,
    /// 生产采样墙钟预算（不含加载、预热、回读和写盘），每批 GPU 完成后检查，帧数仍作硬上限。
    budget_ms: Option<u32>,
    /// 明确给出的表面参数，不通过名字或 alpha 猜测材质类型。
    #[serde(default)]
    surfaces: Vec<SurfaceBinding>,
    /// 让机位启用的独立框实际移除网格，影响所有光路；默认只裁相机可见性。
    #[serde(default)]
    physical_clips: bool,
    #[serde(flatten)]
    view: crate::camera_options::CameraOptions,
    #[serde(default)]
    signals: bool,
    #[serde(default)]
    guides: bool,
    /// 标定用恒定天空辐亮度。指定时移除影棚方向光。
    uniform_sky: Option<f32>,
    /// 诊断用的反弹上限，仍受光追预设本身的上限约束。
    bounce_cap: Option<u32>,
    /// 仅本次任务覆盖快速反弹，缺省保留引擎配置。
    fast_bounce: Option<bool>,
    /// 不折叠相机介质链，反射与透射按常规 BSDF 采样，界面占用反弹预算。
    #[serde(default)]
    sample_interfaces: bool,
    /// 额外允许的离散透射事件；不改变其他散射预算。
    #[serde(default)]
    transmission_budget: u8,
    /// 只请求显示成片。仅提供映射后输出的增强器不能生成线性 EXR。
    #[serde(default)]
    display_only: bool,
    /// 原生网格逐路径统计，含分离直射；signals 同时导出四个可加分量。
    #[serde(default)]
    sample_stats: bool,
    /// 诊断冷启动偏差。预热独立计时，不占用采样预算或进入样本统计，不影响交互默认值。
    #[serde(default)]
    pilot_frames: u32,
    /// 世界中心 xyz、两条正交半轴 xyz、采样概率。不是光源。
    aperture: Option<[f32; 10]>,
    /// 全景成片：六面同源（各 90°）合成 2:1 等距柱状，中心正对当前相机水平朝向。
    #[serde(default)]
    panorama: bool,
}
/// 仅记录相邻时间点之间的非重叠区间。渲染是 CPU 提交到 GPU 完成的墙钟时间，
/// 不是 GPU 时间戳；加载、缓存训练、输出均不能计入采样预算。
struct StageClock {
    last: Instant,
    stages: std::collections::BTreeMap<&'static str, f64>,
}
impl StageClock {
    fn new(last: Instant) -> Self {
        Self {
            last,
            stages: Default::default(),
        }
    }
    fn mark(&mut self, name: &'static str) {
        let now = Instant::now();
        *self.stages.entry(name).or_default() += (now - self.last).as_secs_f64() * 1000.;
        self.last = now;
    }
    fn finish(self, record: &mut serde_json::Value, started: Instant) {
        record["timing_version"] = json!(2);
        record["through_write_ms"] = json!((self.last - started).as_secs_f64() * 1000.);
        record["stage_ms"] = json!(self.stages);
    }
}
/// poll 仅统计显式同步阻塞。提交期间 GPU 已并行工作，不能把等待当作 GPU 总耗时。
#[derive(Default)]
struct RenderWait(std::time::Duration);
impl RenderWait {
    fn sync(&mut self, device: &wgpu::Device) -> Result<()> {
        let start = Instant::now();
        device.poll(wgpu::PollType::wait_indefinitely())?;
        self.0 += start.elapsed();
        Ok(())
    }
    fn breakdown(&self, total: f64) -> serde_json::Value {
        let wait = self.0.as_secs_f64() * 1000.;
        json!({"host_submit_and_control":total-wait,"explicit_wait":wait})
    }
}
impl Request {
    fn camera(
        &self,
        views: &rayweft_view::camera::Views,
        min: glam::Vec3,
        max: glam::Vec3,
    ) -> Result<Orbit> {
        let aspect = self.width as f32 / self.height as f32;
        self.view.resolve(views, min, max, aspect)
    }

    fn comparing(&self) -> bool {
        self.verify_order || self.compare_tile.is_some()
    }

    /// 校验实际交给 GPU 的单次画幅。全景成片在 CPU 逐行写出，不能拿整幅去套单面预算。
    fn render_layout(&self, cap: u32) -> Result<([u32; 2], Option<Paging>)> {
        let full = if self.panorama {
            use crate::photography::panorama;
            ensure!(
                !self.sample_stats
                    && !self.comparing()
                    && self.tile.is_none()
                    && !self.signals
                    && !self.reverse_tiles,
                "全景不支持原始样本、分块对照、诊断分量或显式工作窗"
            );
            panorama::validate_size([self.width, self.height]).map_err(anyhow::Error::msg)?;
            ensure!(self.width <= 8192, "全景最大画幅为 8192×4096");
            [panorama::face_size([self.width, self.height]); 2]
        } else {
            [self.width, self.height]
        };
        let paging = if self.sample_stats {
            None
        } else {
            Paging::select(
                full,
                self.tile,
                self.reverse_tiles,
                cap,
                self.budget_ms.is_some(),
            )
            .map(Paging::headless)
        };
        ensure!(
            if paging.is_some() {
                full.into_iter().all(|s| (64..=32768).contains(&s))
                    && self.tile.is_none_or(|edge| (64..=2048).contains(&edge))
            } else if let Some(t) = self.tile {
                (64..=1024).contains(&t)
                    && (64..=32768).contains(&full[0])
                    && (64..=32768).contains(&full[1])
                    && !self.signals
                    && self.budget_ms.is_none()
                    && self.pilot_frames == 0
                    && self.cache_pilot <= 4096
            } else {
                !self.reverse_tiles
                    && self.cache_pilot == 0
                    && (64..=4096).contains(&full[0])
                    && (64..=4096).contains(&full[1])
                    && !crate::render_session::needs_tiles(full)
            },
            "画幅、工作窗或诊断预算无效；成片窗口边长为 64 至 2048，诊断分页仅支持固定帧数"
        );
        Ok((full, paging))
    }

    fn validate_product(&self, enhanced: bool) -> Result<()> {
        ensure!(
            !self.sample_stats || !self.display_only,
            "原始样本统计与显示成片不能合并请求"
        );
        ensure!(
            !self.cache_queue || self.cache_audit,
            "--cache-queue 需要 --cache-audit"
        );
        ensure!(
            !self.cache_audit || (self.sample_stats && self.tile.is_some() && self.cache_pilot > 0),
            "--cache-audit 需要 --sample-stats、--tile 和正数 --cache-pilot"
        );
        let paged =
            self.tile.is_some() || crate::render_session::needs_tiles([self.width, self.height]);
        if !self.sample_stats {
            ensure!(
                self.cache_pilot == 0 && self.halo == 0,
                "自定先导帧数与保护带仅适用于 --sample-stats"
            );
            if self.comparing() {
                ensure!(paged, "成片对照需要 --tile 或自动分页画幅");
                ensure!(
                    self.budget_ms.is_none(),
                    "成片对照需要固定帧数，不支持 --budget-ms"
                );
                ensure!(
                    !self.display_only || enhanced,
                    "仅显示的成片对照需要启用增强插件；原生对照请去掉 --display-only"
                );
            }
            ensure!(!paged || !self.signals, "分页成片尚不提供诊断分量");
        }
        if self.sample_stats && self.comparing() {
            ensure!(
                self.tile.is_some() && self.cache_pilot > 0,
                "原始分块对照需要 --tile 和正数 --cache-pilot"
            );
        }
        if let Some(other) = self.compare_tile {
            let max = if self.sample_stats { 1024 } else { 2048 };
            ensure!(
                (64..=max).contains(&other) && Some(other) != self.tile && !self.verify_order,
                "对照边长应在 64 至 {max} 之间、与首遍不同，且不能同时验证顺序"
            );
        }
        ensure!(
            !enhanced || self.display_only || self.sample_stats,
            "增强只提供显示成片，请指定 --display-only，不能把显示图当作 HDR"
        );
        Ok(())
    }

    fn frame_limit(&self) -> Result<u32> {
        ensure!(self.budget_ms != Some(0), "采样时间必须大于零");
        if let Some(n) = self.frames {
            ensure!((1..=8192).contains(&n), "帧数应在 1–8192 之间");
            return Ok(n);
        }
        // 原生 Film 以 f32 精确计数；时间模式不继承默认 64 帧。
        Ok(if self.budget_ms.is_some() {
            1 << 24
        } else {
            64
        })
    }
}

// 按已完成吞吐估计剩余工作，逐渐放大批次；避免每帧排空队列。
fn batch_size(done: u32, elapsed: std::time::Duration, budget: std::time::Duration) -> u32 {
    let left = budget.saturating_sub(elapsed).as_secs_f64();
    let estimate = left * f64::from(done) / elapsed.as_secs_f64().max(1e-6);
    ((estimate * 0.5) as u32).clamp(1, done.clamp(1, 64))
}
type Rig = Option<Arc<rayweft_view::light_rig::Rig>>;

/// 网络和解码线程不持有锁；出图和另存在接单时取得同一份不可变照明。
#[derive(Default)]
struct SkySession {
    browser: crate::browser::Browser,
    lighting: SelectedLight,
}
#[derive(Clone, Default)]
struct SelectedLight {
    // 只保留灯具，不在灯组内另存一份编辑前的环境。
    rig: Rig,
    sky: Option<Lighting>,
    source: Option<&'static str>,
    request: Option<u64>,
}
impl SelectedLight {
    fn new(rig: Rig) -> Self {
        let source = rig.as_ref().and_then(|r| r.sky_kind());
        let (rig, sky) = rayweft_view::light_rig::Rig::split(rig);
        Self {
            rig,
            sky,
            source,
            request: None,
        }
    }
    fn record(&self, record: &mut serde_json::Value, uniform: Option<f32>, scene: &FrozenScene) {
        let sky = scene.environment();
        if let Some(sky) = sky {
            record["environment"] = json!(sky);
        }
        if let Some(rig) = &self.rig {
            let origin = if sky.is_some() {
                json!(self.source.unwrap_or("document"))
            } else {
                json!(uniform.unwrap_or(0.))
            };
            record["light_rig"] =
                json!({"source":rig.source,"count":rig.count(),"ies":rig.profiled,"sky":origin});
        } else if let (Some(kind), Some(sky)) = (self.source, sky) {
            record["light_rig"] = json!({"source":sky.map.name,"count":0,"ies":0,"sky":kind});
        }
        if let Some(id) = self.request {
            record["sky_request"] = json!(id);
        }
    }
}
impl SkySession {
    fn parameters(
        &mut self,
        edit: Option<crate::browser::environment::Edit>,
        source: Option<&Lighting>,
    ) -> Result<Output> {
        let current = self.lighting.sky.as_ref().or(source);
        let Some(edit) = edit else {
            return Ok(crate::browser::environment::reply(None, current, None));
        };
        let next = edit.apply(current)?;
        self.browser.supersede();
        self.lighting.sky = Some(next);
        Ok(crate::browser::environment::reply(
            None,
            self.lighting.sky.as_ref(),
            Some(crate::browser::Phase::Configured),
        ))
    }
    fn accept(&mut self, id: u64, reply: Result<crate::browser::Reply>) {
        if let Some(map) = self.browser.reply(None, id, reply) {
            let outcome = map.map(|map| {
                self.lighting.sky = Some(Lighting::new(map));
                self.lighting.source = Some("panorama");
                self.lighting.request = Some(id);
                // 这里只完成配置。成片的 sky_request 才是该次渲染实际使用的版本。
                crate::browser::Phase::Configured
            });
            self.browser.finish(id, outcome);
        }
    }
}
struct Host {
    sky: std::sync::Mutex<SkySession>,
    importer: Arc<Importers>,
    input: PathBuf,
    root: PathBuf,
    provider: Option<Arc<DeviceProvider>>,
    gate: Arc<tokio::sync::Semaphore>,
    // 会话仅保留 GPU 和管线；不保留上个任务的像素、reservoir 或世界空间光照缓存。
    gpu: std::sync::Mutex<Option<Gpu>>,
}
fn exr(dir: &Path, name: &str, size: [u32; 2], pixels: Vec<f32>) -> Result<()> {
    ensure!(
        pixels.iter().all(|v| v.is_finite()),
        "{name} 存在非有限辐亮度"
    );
    let img = image::Rgb32FImage::from_raw(size[0], size[1], pixels).context("输出尺寸不符")?;
    img.save(dir.join(format!("{name}.exr")))?;
    Ok(())
}
// 反弹上限只约束显式路径。缓存可补足余下光照，不能把两种记录按相同跳数比较。
fn transport_settings(core: &threert_render::live::LiveCore, frozen: bool) -> serde_json::Value {
    let cache = core.has_film_cache();
    json!({
        "radiance_cache":if !cache {"off"} else if frozen {"frozen"} else {"online"},
        "bounce_cap_scope":"explicit_path",
        "adaptive_cache":cache && core.adaptive_cache,
        "indirect_reuse_requested":core.indirect_reuse,
        "indirect_reuse_available":cache && core.indirect_reuse,
        "adaptive_indirect_requested":core.adaptive_indirect,
        "light_reuse_requested":core.light_reuse
    })
}

impl Host {
    fn new(
        importer: Arc<Importers>,
        input: PathBuf,
        root: PathBuf,
        provider: Option<Arc<DeviceProvider>>,
        rig: Rig,
    ) -> Result<Self> {
        let input = input.canonicalize()?;
        ensure!(input.is_file(), "需要模型文件");
        std::fs::create_dir_all(&root)?;
        Ok(Self {
            input,
            root: root.canonicalize()?,
            sky: std::sync::Mutex::new(SkySession {
                browser: Default::default(),
                lighting: SelectedLight::new(rig),
            }),
            provider,
            importer,
            gate: Arc::new(tokio::sync::Semaphore::new(1)),
            gpu: Default::default(),
        })
    }
    /// 未显式选择时，才在文件线程读授权文档。读取期间不持天球锁，也不能覆盖新下载。
    async fn environment(
        &self,
        files: &crate::files::Files,
        edit: Option<crate::browser::environment::Edit>,
    ) -> Result<Output> {
        let selection = {
            let mut session = self
                .sky
                .lock()
                .map_err(|_| anyhow::anyhow!("天球会话异常"))?;
            if session.lighting.sky.is_some() {
                return session.parameters(edit, None);
            }
            session.browser.selection()
        };
        let permit = self
            .gate
            .clone()
            .try_acquire_owned()
            .context("已有文档或渲染任务")?;
        let importer = self.importer.clone();
        let input = self.input.clone();
        let source = files
            .run(crate::files::Lane::Model, move || {
                let _permit = permit;
                Ok(importer.open(&input)?.world.remove_resource::<Lighting>())
            })
            .await?;
        let mut session = self
            .sky
            .lock()
            .map_err(|_| anyhow::anyhow!("天球会话异常"))?;
        ensure!(
            selection == session.browser.selection() && session.lighting.sky.is_none(),
            "环境读取期间天球已切换，请重新查询"
        );
        session.parameters(edit, source.as_ref())
    }
    fn lighting(&self) -> Result<SelectedLight> {
        Ok(self
            .sky
            .lock()
            .map_err(|_| anyhow::anyhow!("天球会话异常"))?
            .lighting
            .clone())
    }
    fn render(
        &self,
        r: Request,
        lighting: SelectedLight,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<Output> {
        let provider = self.provider.as_ref().filter(|p| p.start_enabled);
        r.validate_product(provider.is_some())?;
        let cap = r.frame_limit()?;
        let (full, paging) = r.render_layout(cap)?;
        let started = Instant::now();
        let mut clock = StageClock::new(started);
        ensure!(
            !r.name.is_empty()
                && r.name.len() <= 64
                && r.name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "任务名仅允许英数、减号和下划线"
        );
        ensure!(
            r.uniform_sky.is_none() || lighting.source.is_none(),
            "不能同时指定均匀天空与程序天空或全景天空"
        );
        ensure!(
            !r.guides || (r.sample_stats && r.tile.is_none()),
            "引导通道需要整帧 --sample-stats"
        );
        ensure!(
            r.halo <= 64 && (r.tile.is_some() || r.halo == 0),
            "非法分块邻域"
        );
        ensure!(
            r.transmission_budget <= 16 && (r.transmission_budget == 0 || r.sample_interfaces),
            "额外透射预算需要常规界面采样，最多16次"
        );
        let destination = self.root.join(&r.name);
        ensure!(!destination.try_exists()?, "任务名已使用");
        ensure!(
            r.pilot_frames <= 4096 && (r.pilot_frames == 0 || r.sample_stats),
            "预热仅适用于样本诊断，最多 4096 帧"
        );
        clock.mark("validate");
        let mut document = self.importer.open(&self.input)?;
        clock.mark("import");
        let raster = document.extract()?;
        let (min, max) = (raster.min, raster.max);
        drop(raster);
        clock.mark("extract");
        let camera = r.camera(&document.views(), min, max)?;
        let mut view = FrozenView::selected(&mut document, camera, r.view.shot)?;
        let clip_count = view.clip_count();
        let mut native = document.active_snapshot();
        apply_surfaces(&mut native, &r.surfaces)?;
        use rayweft_view::trace::Illumination;
        let light = match r.uniform_sky {
            Some(level) => match &lighting.rig {
                Some(rig) => Illumination::Rig(rig.clone(), level),
                None => Illumination::UniformSky(level),
            },
            None => {
                let sky = lighting
                    .sky
                    .clone()
                    .or_else(|| document.world.get_resource::<Lighting>().cloned());
                Illumination::from_scene(sky, lighting.rig.clone())
            }
        };
        let scene = FrozenScene::new(&document, &self.input, native, light)?;
        clock.mark("camera_materials");
        // 与窗口共用相同的冻结和切分。先做 CPU 求值，失败或取消时还没有取走设备。
        let evaluated = scene.evaluate(view.world, r.physical_clips, view.clips.as_ref(), stop)?;
        if r.physical_clips {
            clock.mark("physical_slice");
        }
        let size = if r.sample_stats {
            r.tile.map_or(full, |t| [t, t])
        } else {
            full
        };
        let initial_size = if paging.is_some() {
            pilot_size(full)
        } else {
            size
        };
        let previous = self
            .gpu
            .lock()
            .map_err(|_| anyhow::anyhow!("设备池异常"))?
            .take();
        let resident = previous.is_some();
        let gpu = match previous {
            Some(gpu) => gpu,
            None => rayweft_view::device::open(
                rayweft_view::device::Workload::Trace,
                self.provider.as_ref().map(|p| p.open),
                |_| {},
            )?,
        };
        clock.mark("device");
        // 诊断的原始均值以同一 EV0 参考采样。ThreeRT 的间接光上限随镜头
        // 变化，不能只跳过后期；回执仍记录请求的机位而非这个内部参考值。
        let lens = if r.sample_stats {
            camera.with_exposure(Default::default())?
        } else {
            camera
        };
        let (mut trace, physical) =
            evaluated.open_with_caps(gpu, lens, initial_size, stop, &view.caps)?;
        view.physical = physical;
        // 包括诊断样本、分块和先导在内，均在第一次发射射线前绑定同一份快照。
        view.sync(&mut trace)?;
        let core = &mut trace.core;
        if r.sample_stats {
            core.enable_static_contact_probe();
        }
        if let Some(fast) = r.fast_bounce {
            core.fast_bounce = fast;
        }
        if r.sample_interfaces {
            core.sample_interfaces = true;
            core.transmission_budget = r.transmission_budget;
        }
        if let Some([x, y, z, ux, uy, uz, vx, vy, vz, p]) = r.aperture {
            core.set_sky_aperture([x, y, z], [ux, uy, uz], [vx, vy, vz], p)?;
        }
        if let Some(limit) = r.bounce_cap {
            ensure!((1..=8).contains(&limit), "反弹上限必须是 1 到 8");
            core.bounces = limit;
        }
        core.g.device.poll(wgpu::PollType::wait_indefinitely())?;
        let scene_details = core.load_timings().to_vec();
        clock.mark("scene_build_sync");
        // 先完成整个目录，再一次发布；取消、编码失败时 TempDir 自动清理。
        let stage = tempfile::Builder::new()
            .prefix(".render-")
            .tempdir_in(&self.root)?;
        let dir = stage.path();
        if r.panorama {
            use crate::photography::panorama;
            // 只建场一次，六个镜头共享同一份几何、可见性、光照与设备。每个面都从零积累。
            let mut session = RenderSession::default();
            let mut pass = provider
                .map(|p| prepare_pass(p, &trace.core.g, size, false, stop))
                .transpose()?;
            let mut display = Vec::with_capacity(panorama::FACE_COUNT);
            let mut linear = Vec::with_capacity(panorama::FACE_COUNT);
            let mut faces = serde_json::Map::new();
            let mut exposure = camera.exposure();
            let budget = r
                .budget_ms
                .map(|ms| std::time::Duration::from_millis(ms.into()));
            for (name, pose) in panorama::FACE_NAMES
                .into_iter()
                .zip(crate::photography::panorama_cameras(camera)?)
            {
                ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
                view.camera = pose.with_exposure(exposure)?;
                trace.update(view.camera, size)?;
                trace.core.reset_history();
                let mut plan =
                    session.plan(&trace.core, view.clone(), size, provider.map(|p| p.label))?;
                plan.prepare_exposure(&mut trace, false)?;
                // 第一面按当前机位测光，后续面锁定同一个值，避免天空和地面的明暗拼缝。
                exposure = plan.capture_camera()?.exposure();
                if !r.display_only {
                    plan.require_linear()?;
                }
                let task = RenderRequest::new(plan, None, &self.root);
                let start = Instant::now();
                let mut frames = 0;
                let mut next_check = 1;
                let mut wait = RenderWait::default();
                while frames < cap {
                    ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
                    let Some(next) = session.advance(
                        &mut trace.core,
                        &task,
                        frames,
                        DisplayState::Ready,
                        pass.as_mut(),
                    )?
                    else {
                        continue;
                    };
                    frames = next;
                    if let Some(limit) = budget
                        && frames >= next_check
                    {
                        wait.sync(&trace.core.g.device)?;
                        let elapsed = start.elapsed();
                        if elapsed >= limit {
                            break;
                        }
                        next_check += batch_size(frames, elapsed, limit);
                    }
                }
                let result = session.finish(&mut trace.core, task.id)?;
                display.push(result.read_display_bgra()?);
                if !r.display_only {
                    linear.push(result.read_linear_rgba()?);
                }
                faces.insert(
                    name.into(),
                    json!({"frames":frames, "rotation":pose.rotation().to_array(), "size":size}),
                );
            }
            let equirect = [r.width, r.height];
            let side = size[0];
            let mut summary = json!({
                "name":r.name, "path":destination, "size":equirect, "face_size":side,
                "product":"panorama", "projection":"equirectangular", "faces":faces,
                "panorama":{"projection":"equirectangular", "width":r.width, "height":r.height, "face_size":side, "faces":panorama::FACE_NAMES},
                "physical_clips":r.physical_clips, "camera_clip_count":clip_count, "display_only":r.display_only,
                "face_exposure":exposure, "application":env!("CARGO_PKG_VERSION")
            });
            r.view.record(camera, &mut summary);
            lighting.record(&mut summary, r.uniform_sky, &scene);
            if !r.display_only {
                ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
                let refs: Vec<_> = linear.iter().map(Vec::as_slice).collect();
                rayweft_output::Target::new_file(dir.join("linear.exr"))?.publish(|file| {
                    crate::render_session::equirect_exr(
                        file,
                        equirect,
                        side,
                        &refs,
                        json!({"panorama":summary["panorama"], "face_exposure":exposure, "application":env!("CARGO_PKG_VERSION")}).to_string(),
                    )
                })?;
            }
            drop(linear);
            ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
            let refs: Vec<_> = display.iter().map(Vec::as_slice).collect();
            rayweft_output::Target::new_file(dir.join("display.png"))?.publish(|file| {
                crate::render_session::equirect_png(
                    file,
                    equirect,
                    side,
                    &refs,
                    summary.to_string(),
                )
            })?;
            std::fs::write(
                dir.join("result.json"),
                serde_json::to_vec_pretty(&summary)?,
            )?;
            drop(session);
            publish_directory(&stage, &destination, stop)?;
            *self.gpu.lock().map_err(|_| anyhow::anyhow!("设备池异常"))? = Some(trace.core.g);
            return Ok(Output::Json(summary));
        }
        if let Some(t) = r.tile.filter(|_| r.sample_stats) {
            core.path_film = true;
            let d = core.g.device.clone();
            ensure!(
                !core.g.merged || (r.halo == 0 && r.compare_tile.is_none()),
                "合并式 GPU 布局不支持带缓存换尺寸"
            );
            if r.cache_audit {
                crate::cache_audit::validate(core)?;
            }
            let mut pass_ms = Vec::new();
            let primary = crate::tiled_exr::TileLayout::new(full, t, r.halo)?;
            let count = primary.count();
            // 文件名、顺序与实际执行共用一份计划，不从请求的块数推断有效网格。
            let first = (primary, t, r.reverse_tiles, "linear.exr");
            let second = if r.verify_order {
                Some((primary, t, !r.reverse_tiles, "opposite.exr"))
            } else if let Some(edge) = r.compare_tile {
                Some((
                    crate::tiled_exr::TileLayout::new(full, edge, r.halo)?,
                    edge,
                    r.reverse_tiles,
                    "alternate.exr",
                ))
            } else {
                None
            };
            let mut passes = Vec::new();
            let mut written = Vec::new();
            clock.mark("output_prepare");
            let ready = clock.last - started;
            let mut last_frame = None;
            if r.cache_pilot > 0 {
                core.begin_film_pilot([r.width, r.height])?;
                for frame in 0..r.cache_pilot {
                    ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
                    if r.cache_queue && frame + 1 == r.cache_pilot {
                        // 只借用实际追踪尺寸；发射和提交不变，等待冻结后再读队列。
                        core.render_with_inputs(1, None, |_, inputs| {
                            last_frame = Some((inputs.trace_size, frame));
                        });
                        ensure!(last_frame.is_some(), "未收到先导末帧尺寸");
                    } else {
                        core.render(1, |_, _| {});
                    }
                }
                d.poll(wgpu::PollType::wait_indefinitely())?;
                core.freeze_film_cache()?;
                d.poll(wgpu::PollType::wait_indefinitely())?;
                clock.mark("cache_pilot");
            }
            // 只在冻结边界新建读回管线，不改变先导的提交与等待。检查开销不记入任一遍。
            let (mut audit, batch) = if r.cache_audit {
                // 审计与底片紧邻创建。合并最外层批次，避免额外提取一次完整的驱动管线缓存。
                let batch = core.g.pipeline_cache().map(|cache| cache.batch());
                let audit = crate::cache_audit::Audit::begin(core, dir, last_frame)?;
                clock.mark("cache_audit");
                (Some(audit), batch)
            } else {
                (None, None)
            };
            // 同一任务的正逆序共用一份工作区，尺寸对照也不需要第二条管线。
            let mut film = crate::sample_film::SampleFilm::mean(&core.g, [primary.side(); 2])?;
            // 和未开启检查时一样，底片准备阶段结束时统一完成持久化。
            drop(batch);
            clock.mark("film_prepare");
            for (layout, edge, reverse, file) in std::iter::once(first).chain(second) {
                let begin = clock.last;
                let mut pass = StageClock::new(begin);
                let mut wait = RenderWait::default();
                let count = layout.count();
                let side = layout.side();
                core.resize(side, side)?;
                film.resize(&d, [side; 2])?;
                d.poll(wgpu::PollType::wait_indefinitely())?;
                pass.mark("resize_sync");
                let temp = dir.join("partial.exr");
                let writer = crate::tiled_exr::TiledExr::new(&temp, layout)?;
                pass.mark("exr_open");
                let index = writer.pipeline(|send| {
                    for j in 0..count {
                        let i = if reverse { count - 1 - j } else { j };
                        let region = layout.region(i).context("分块越界")?;
                        core.begin_film_window(region.origin(), [r.width, r.height])?;
                        pass.mark("tile_prepare");
                        for sample in 0..cap {
                            ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
                            let mut native = false;
                            core.render_with_inputs(1, None, |e, frame| {
                                if let Some((px, direct)) = frame.film {
                                    native = true;
                                    film.encode(&d, e, sample, px, direct);
                                }
                            });
                            ensure!(native, "不支持非原生瓦片");
                        }
                        wait.sync(&d)?;
                        pass.mark("render");
                        let mut layers = film.read(&d, &core.g.queue, cap)?;
                        pass.mark("readback");
                        send(region, std::mem::take(&mut layers[0].1))?;
                        drop(layers);
                        pass.mark("exr_handoff_release");
                    }
                    Ok(())
                })?;
                let path = dir.join(file);
                std::fs::rename(&temp, &path)?;
                written.push((index, path));
                pass.mark("exr_finish");
                pass_ms.push((pass.last - begin).as_secs_f64() * 1000.);
                clock.last = pass.last;
                for (&key, &ms) in &pass.stages {
                    *clock.stages.entry(key).or_default() += ms;
                }
                passes.push(json!({
                    "edge":edge, "tiles":count, "grid":layout.grid(), "work_size":[side,side],
                    "reverse":reverse, "file":file, "frames":cap,
                    "render_detail_ms":wait.breakdown(pass.stages["render"]),
                    "render_wait_ms":pass.stages["render"], "stage_ms":pass.stages
                }));
                if let Some(audit) = audit.as_mut() {
                    ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
                    audit.after_pass(core, dir, file)?;
                    clock.mark("cache_audit");
                }
            }
            let mut record = json!({
                "resident":resident, "render_wait_ms":passes[0]["render_wait_ms"], "passes":passes,
                "size":full, "tile":t, "tiles":count, "halo":r.halo, "compare_tile":r.compare_tile,
                "pass_ms":pass_ms, "cache_pilot":r.cache_pilot, "pilot_ms":clock.stages.get("cache_pilot").copied().unwrap_or_default(),
                "reverse":r.reverse_tiles, "frames":cap, "uniform_sky":r.uniform_sky,
                "aperture":r.aperture, "surfaces":r.surfaces, "fast_bounce":core.fast_bounce,
                "transmission_budget":core.transmission_budget, "sample_interfaces":core.sample_interfaces,
                "bounce_cap":core.bounces, "seed":threert_render::rng_seed(), "approx":core.g.approx,
                "setup_ms":ready.as_secs_f64()*1000., "linear":"native-path-mean-tiled"
            });
            if r.cache_pilot > 0 {
                record["pilot_size"] = json!(initial_size);
            }
            if let Some(audit) = audit {
                record["cache_audit"] = audit.finish();
                clock.mark("cache_audit");
            }
            // 两个写线程已收回，文件关闭并改名。比较失败或取消会让整个暂存目录失效。
            if let [(a, path), (b, other)] = written.as_slice() {
                let mut comparison = a.compare(path, b, other, stop)?;
                comparison["kind"] = json!(if r.verify_order { "order" } else { "tile_size" });
                comparison["shared_pilot"] = json!(true);
                comparison["pilot_size"] = json!(initial_size);
                comparison["pilot_frames"] = json!(r.cache_pilot);
                comparison["frames_per_pass"] = json!(cap);
                record["comparison"] = comparison;
                clock.mark("comparison");
            }
            r.view.record(camera, &mut record);
            record["camera_clip_count"] = json!(clip_count);
            record["physical_clips"] = json!(r.physical_clips);
            record["physical_slice"] = json!(physical);
            lighting.record(&mut record, r.uniform_sky, &scene);
            record["transport"] = transport_settings(core, r.cache_pilot > 0);
            record["scene_diagnostics"] = json!(scene_details);
            clock.finish(&mut record, started);
            record["product"] = json!("raw-path-statistics");
            std::fs::write(dir.join("result.json"), serde_json::to_vec_pretty(&record)?)?;
            publish_directory(&stage, &destination, stop)?;
            *self.gpu.lock().map_err(|_| anyhow::anyhow!("设备池异常"))? = Some(trace.core.g);
            return Ok(Output::Json(record));
        }
        let mut session = RenderSession::default();
        let mut pass = None;
        let mut film = None;
        let mut task = None;
        if r.sample_stats {
            core.path_film = true;
            film = Some(crate::sample_film::SampleFilm::with_guides(
                &core.g, size, r.signals, r.guides,
            )?);
        } else {
            if let Some(provider) = provider {
                pass = Some(prepare_pass(
                    provider,
                    &core.g,
                    size,
                    paging.is_some(),
                    stop,
                )?);
            }
            let mut plan = session.plan(core, view, size, provider.map(|p| p.label))?;
            plan.prepare_exposure(&mut trace, paging.is_some())?;
            if !r.display_only {
                plan.require_linear()?;
            }
            // Windows 不允许重命名含有打开的临时底片的目录。工作文件与发布目录同卷、互为兄弟。
            task = Some(RenderRequest::new(plan, paging, &self.root));
            if r.comparing() {
                session.trace_pages();
            }
        }
        let core = &mut trace.core;
        let d = core.g.device.clone();
        d.poll(wgpu::PollType::wait_indefinitely())?;
        clock.mark("film_prepare");
        let ready = clock.last - started;
        for _ in 0..r.pilot_frames {
            ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
            core.render(1, |_, _| {});
        }
        if r.pilot_frames > 0 {
            d.poll(wgpu::PollType::wait_indefinitely())?;
            clock.mark("pilot");
        }
        let mut wait = RenderWait::default();
        let mut sampling = clock.last;
        let mut pilot_frames = r.pilot_frames;
        let mut frames = 0u32;
        let budget = r
            .budget_ms
            .map(|ms| std::time::Duration::from_millis(ms.into()));
        let mut next_check = 1;
        let mut checks = 0u32;
        let mut synced = 0;
        while frames < cap {
            ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
            if let Some(film) = &film {
                let mut native = false;
                core.render_with_inputs(1, None, |e, frame| {
                    if let Some((px, direct)) = frame.film {
                        native = true;
                        film.encode(&d, e, frames, px, direct);
                    }
                });
                ensure!(native, "样本统计不接受低分辨率重复采样");
                frames += 1;
            } else {
                let task = task.as_ref().context("缺少成片请求")?;
                let warming = session.warming(task);
                let ready =
                    session.advance(core, task, frames, DisplayState::Ready, pass.as_mut())?;
                if warming {
                    pilot_frames += 1;
                    if !session.warming(task) {
                        clock.mark("pilot");
                        sampling = clock.last;
                    }
                }
                let Some(next) = ready else {
                    continue; // 先导和未覆盖全幅的工作窗都不计入有效帧数。
                };
                frames = next;
            }
            if let Some(limit) = budget
                && (paging.is_some() || frames >= next_check)
            {
                wait.sync(&d)?;
                checks += 1;
                synced = frames;
                let elapsed = sampling.elapsed();
                if elapsed >= limit {
                    break;
                }
                next_check += batch_size(frames, elapsed, limit);
            }
        }
        if synced != frames {
            wait.sync(&d)?;
        }
        clock.mark("render");
        ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
        let mut result = None;
        let mut comparison = None;
        if let Some(mut film) = film {
            let layers = film.read(&d, &core.g.queue, frames)?;
            clock.mark("readback");
            for (channel, rgb) in layers {
                exr(dir, channel, size, rgb)?;
            }
        } else {
            let task = task.context("缺少成片请求")?;
            let published = if r.comparing() {
                let (first, report) = visual::Repeat {
                    edge: r.compare_tile,
                    dir,
                    clock: &mut clock,
                    stop,
                }
                .run(&mut session, core, &task, pass.as_mut())?;
                comparison = Some(report);
                first
            } else {
                session.finish(core, task.id)?.clone()
            };
            if !r.display_only {
                published.save_linear(&dir.join("linear.exr"))?;
            }
            result = Some(published);
        }
        if !r.display_only {
            clock.mark("exr_write");
        }
        if r.signals && !r.sample_stats {
            let signals = core.read_signals()?;
            clock.mark("signals_readback");
            for (name, pixels) in ["diffuse", "specular", "emission"].into_iter().zip(signals) {
                exr(dir, name, size, pixels)?;
            }
            clock.mark("signals_write");
        }
        if let Some(published) = &result {
            published.save_png(&dir.join("display.png"))?;
            clock.mark("png_write");
        }
        let mut record = json!({"name":r.name,"path":destination,"size":size,"render_detail_ms":wait.breakdown(clock.stages["render"]),"aperture":r.aperture,"pilot_frames":pilot_frames,"fast_bounce":core.fast_bounce,"transmission_budget":core.transmission_budget,"sample_interfaces":core.sample_interfaces,"bounce_cap":core.bounces,"uniform_sky":r.uniform_sky,"frames":frames,"surfaces":r.surfaces,"frame_cap":if budget.is_some(){r.frames}else{Some(cap)},"budget_ms":r.budget_ms,"bounds":[min.to_array(),max.to_array()],"resident":resident,"setup_ms":ready.as_secs_f64()*1000.,"pilot_ms":(sampling-started-ready).as_secs_f64()*1000.,"render_wait_ms":clock.stages["render"],"variance":r.sample_stats&&frames>=2,"approx":core.g.approx,"seed":threert_render::rng_seed(),"linear":if r.sample_stats {Some("native-path-mean-before-reconstruction")} else if r.display_only {None} else {Some("live-reconstructed-before-exposure")},"signals":r.signals});
        r.view.record(camera, &mut record);
        record["camera_clip_count"] = json!(clip_count);
        record["physical_clips"] = json!(r.physical_clips);
        record["physical_slice"] = json!(physical);
        record["product"] = json!(if r.sample_stats {
            "raw-path-statistics"
        } else {
            "render-result"
        });
        if let Some(published) = result {
            record["result"] = published.metadata();
        }
        if let Some(report) = comparison {
            record["comparison"] = report;
        }
        record["budget_checks"] = json!(checks);
        let actual = clock.stages["render"];
        record["stop_reason"] = json!(if r.budget_ms.is_some_and(|ms| actual >= f64::from(ms)) {
            "time_budget"
        } else if r.frames.is_none() && budget.is_some() {
            "sample_counter_limit"
        } else {
            "frame_cap"
        });
        record["budget_overrun_ms"] = json!(r.budget_ms.map(|ms| (actual - f64::from(ms)).max(0.)));
        lighting.record(&mut record, r.uniform_sky, &scene);
        record["guides"] = json!(r.guides);
        record["transport"] = transport_settings(core, paging.is_some());
        record["scene_diagnostics"] = json!(scene_details);
        clock.finish(&mut record, started);
        std::fs::write(dir.join("result.json"), serde_json::to_vec_pretty(&record)?)
            .with_context(|| format!("写入任务记录 {}", dir.display()))?;
        drop(session); // 输出都已消费，发布之前释放冻结的槽位和分页底片。
        publish_directory(&stage, &destination, stop)?;
        *self.gpu.lock().map_err(|_| anyhow::anyhow!("设备池异常"))? = Some(trace.core.g);
        Ok(Output::Json(record))
    }
}
/// 仅无头任务需要等待。窗口用同一个插件的重绘通知，不阻塞事件循环。
fn prepare_pass(
    provider: &DeviceProvider,
    gpu: &Gpu,
    size: [u32; 2],
    paged: bool,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<Box<dyn rayweft_render_device_api::FramePass>> {
    let mut pass = (provider.create)();
    ensure!(!pass.input_only(), "增强输入探针不会输出成片");
    let size = crate::render_session::pass_size(pass.as_ref(), size, paged)?;
    let wake = std::thread::current();
    pass.set_waker(Arc::new(move || wake.unpark()));
    let pipelines = rayweft_view::device::pipelines(gpu);
    loop {
        if stop.load(std::sync::atomic::Ordering::Acquire) {
            pass.suspend();
            anyhow::bail!("已取消");
        }
        pass.prepare(&pipelines, size)?;
        if !pass.pending() {
            return Ok(pass);
        }
        if !pass.completed() {
            std::thread::park_timeout(std::time::Duration::from_millis(100));
        }
    }
}

fn publish_directory(
    stage: &tempfile::TempDir,
    dst: &Path,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<()> {
    ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
    ensure!(!dst.try_exists()?, "任务名已使用");
    std::fs::rename(stage.path(), dst).with_context(|| {
        format!(
            "发布成片目录 {} → {}",
            stage.path().display(),
            dst.display()
        )
    })?;
    Ok(())
}

struct Cancel(Arc<std::sync::atomic::AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}
fn register(ctx: &Context, bus: &Arc<Commands>, host: &Arc<Host>) -> Result<()> {
    let model_host = host.clone();
    crate::model_io::register(
        ctx,
        bus,
        &host.importer,
        &host.input,
        &host.root,
        &host.gate,
        move || Ok(model_host.lighting()?.sky),
    )?;
    let provider = ctx.try_service::<rayweft_view::catalog::Catalog>()?;
    let files = ctx.try_service::<crate::files::Files>()?;
    let light_host = host.clone();
    let light_files = files.clone();
    crate::browser::environment::register(ctx, bus, move |document, edit| {
        let host = light_host.clone();
        let files = light_files.clone();
        async move {
            ensure!(document.is_none(), "无窗口已绑定输入模型，请省略 document");
            host.environment(&files, edit).await
        }
    })?;
    let sky_host = host.clone();
    crate::browser::register(ctx, bus, move |action| {
        let host = sky_host.clone();
        let files = files.clone();
        let provider = provider.clone();
        async move {
            let mut session = host
                .sky
                .lock()
                .map_err(|_| anyhow::anyhow!("天球会话异常"))?;
            let output = session.browser.command(action)?;
            for work in session.browser.take_requests() {
                let weak = Arc::downgrade(&host);
                if let Err((id, e)) = work.dispatch(&files, provider.clone(), move |id, reply| {
                    if let Some(host) = weak.upgrade()
                        && let Ok(mut sky) = host.sky.lock()
                    {
                        sky.accept(id, reply);
                    }
                }) {
                    session.accept(id, Err(e));
                }
            }
            Ok(output)
        }
    })?;
    let host = host.clone();
    bus.register(
        ctx,
        "render_frame",
        "无窗口固定机位：成片为同版本线性 EXR 与显示 PNG，display_only 仅输出显示；sample_stats 仅导出原始统计；physical_clips 让独立框影响真实光路；panorama 从当前相机眼点拍六个 90° 面合成 2:1 等距柱状全景（宽为高的 2 倍，上限 8192×4096）。",
        move |r: Request| {
            let host = host.clone();
            async move {
                let permit = host
                    .gate
                    .clone()
                    .try_acquire_owned()
                    .context("已有渲染任务")?;
                let lighting = host.lighting()?;
                let cancel = Cancel(Arc::default());
                let stop = cancel.0.clone();
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    host.render(r, lighting, &stop)
                })
                .await?
            }
        },
    )?;
    Ok(())
}
// CLI 只做参数转换，与 render_frame 共享 Request、校验和渲染器。
fn parse_job(mut args: impl Iterator<Item = String>) -> Result<Request> {
    let mut job = json!({"name":args.next().context("缺少任务名")?,"width":960,"height":540});
    while let Some(arg) = args.next() {
        let key = arg
            .strip_prefix("--")
            .context("参数应以 -- 开头")?
            .replace('-', "_");
        let mut take = || args.next().with_context(|| format!("{arg} 缺少参数"));
        if let Some(value) = crate::camera_options::camera_arg(&key, &mut take)? {
            job[key] = value;
            continue;
        }
        let val = match key.as_str() {
            "signals" | "sample_stats" | "sample_interfaces" | "reverse_tiles" | "verify_order"
            | "cache_audit" | "cache_queue" | "guides" | "display_only" | "fast_bounce"
            | "physical_clips" | "panorama" => {
                json!(true)
            }
            "no_fast_bounce" => {
                job["fast_bounce"] = json!(false);
                continue;
            }
            "aperture" => {
                let mut v = vec![];
                for _ in 0..10 {
                    v.push(take()?.parse::<f32>()?);
                }
                json!(v)
            }
            "surfaces" => {
                let s = std::fs::read_to_string(take()?)?;
                serde_json::from_str(s.trim_start_matches('\u{feff}'))?
            }
            "uniform_sky" => json!(take()?.parse::<f32>()?),
            "frames"
            | "tile"
            | "halo"
            | "compare_tile"
            | "cache_pilot"
            | "budget_ms"
            | "bounce_cap"
            | "transmission_budget"
            | "pilot_frames" => json!(take()?.parse::<u32>()?),
            _ => anyhow::bail!("未知出图参数 {arg}"),
        };
        job[key] = val;
    }
    Ok(serde_json::from_value(job)?)
}
pub fn once(
    importer: Arc<Importers>,
    provider: Option<Arc<DeviceProvider>>,
    mut args: impl Iterator<Item = std::ffi::OsString>,
    rig: Rig,
) -> Result<()> {
    let input = PathBuf::from(args.next().context("--render <模型> <输出目录> <任务名>")?);
    let root = PathBuf::from(args.next().context("缺少输出目录")?);
    let job = parse_job(args.map(|v| v.to_string_lossy().into_owned()))?;
    let host = Host::new(importer, input, root, provider, rig)?;
    if let Output::Json(record) = host.render(job, host.lighting()?, &Default::default())? {
        println!("{record}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/headless.rs"]
mod cli_tests;

pub async fn serve(
    ctx: &Context,
    importer: Arc<Importers>,
    input: PathBuf,
    root: PathBuf,
    provider: Option<Arc<DeviceProvider>>,
    rig: Rig,
) -> Result<()> {
    let host = Arc::new(Host::new(importer, input, root, provider, rig)?);
    let commands = ctx
        .spawn(PreparedPlugin::from_input(CommandPlugin, ()))
        .await?;
    let bus = ctx.try_service::<Commands>()?;
    let routes = ctx
        .spawn(PreparedPlugin::from_input(
            super::automation::Provider(register),
            (bus.clone(), host),
        ))
        .await?;
    let closed = Arc::new(tokio::sync::Notify::new());
    let notify = closed.clone();
    let transport = ctx
        .spawn(PreparedPlugin::from_input(
            cordis_mcp::Stdio,
            cordis_mcp::Options {
                commands: bus,
                disconnected: Arc::new(move || notify.notify_one()),
            },
        ))
        .await?;
    closed.notified().await;
    transport.dispose().await?;
    routes.dispose().await?;
    commands.dispose().await?;
    Ok(())
}
