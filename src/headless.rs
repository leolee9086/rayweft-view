//! 离屏任务宿主。模型和写入根目录由启动者指定，不让 MCP 客户端任意选择文件系统路径。
//! 复用窗口的 Importers、Document 和 Trace；第一阶段导出的是实时重建信号，不是独立积分参考。
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, PreparedPlugin};
use cordis_commands::{CommandPlugin, Commands, Output, Source};
use rayweft_render_device_api::DeviceProvider;
use rayweft_view::{camera::Orbit, import::Importers, trace::Trace};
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

#[derive(Deserialize, JsonSchema)]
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
    /// 原生 Film 的分块边长，指定后输出线性 tiled EXR。
    tile: Option<u32>,
    #[serde(default)]
    reverse_tiles: bool,
    /// 先导帧覆盖全视场，仅训练世界缓存；生产阶段使用只读快照。
    #[serde(default)]
    cache_pilot: u32,
    /// 用同一份只读世界缓存再执行一次相反顺序，独立写出供逐块校验。
    #[serde(default)]
    verify_order: bool,
    /// 同一份世界快照下，改用另一块宽作对照。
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
    eye: Option<[f32; 3]>,
    target: Option<[f32; 3]>,
    /// 世界方向四元数 xyzw，与 target 二选一。
    orientation: Option<[f32; 4]>,
    orbit_distance: Option<f32>,
    /// 垂直视角（度），省略保持原45度构图。
    vertical_fov: Option<f32>,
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
    /// 原生网格逐路径统计，含分离直射；signals 同时导出四个可加分量。
    #[serde(default)]
    sample_stats: bool,
    /// 诊断冷启动偏差。预热独立计时，不占用采样预算或进入样本统计，不影响交互默认值。
    #[serde(default)]
    pilot_frames: u32,
    /// 世界中心 xyz、两条正交半轴 xyz、采样概率。不是光源。
    aperture: Option<[f32; 10]>,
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

fn light_record(rig: &rayweft_view::light_rig::Rig, uniform: Option<f32>) -> serde_json::Value {
    let sky = match rig.sky_kind() {
        Some(kind) => json!(kind),
        None => json!(uniform.unwrap_or(0.)),
    };
    json!({"source":rig.source,"count":rig.count(),"ies":rig.profiled,"sky":sky})
}
struct Host {
    rig: Rig,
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
            rig,
            provider,
            importer,
            gate: Arc::new(tokio::sync::Semaphore::new(1)),
            gpu: Default::default(),
        })
    }
    fn render(&self, r: Request, stop: &std::sync::atomic::AtomicBool) -> Result<Output> {
        let cap = r.frame_limit()?;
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
            if let Some(t) = r.tile {
                (64..=1024).contains(&t)
                    && (64..=32768).contains(&r.width)
                    && (64..=32768).contains(&r.height)
                    && !r.signals
                    && r.budget_ms.is_none()
                    && r.pilot_frames == 0
                    && r.cache_pilot <= 4096
            } else {
                !r.reverse_tiles
                    && r.cache_pilot == 0
                    && (64..=4096).contains(&r.width)
                    && (64..=4096).contains(&r.height)
                    && u64::from(r.width) * u64::from(r.height) <= 4194304
            },
            "整帧或分块预算无效；分块仅支持固定帧数、无附加信号"
        );
        ensure!(
            r.uniform_sky.is_none() || self.rig.as_ref().and_then(|rig| rig.sky_kind()).is_none(),
            "不能同时指定均匀天空与程序天空或全景天空"
        );
        ensure!(
            !r.guides || (r.sample_stats && r.tile.is_none()),
            "引导通道需要整帧 --sample-stats"
        );
        ensure!(!r.verify_order || r.cache_pilot > 0, "顺序验证需要先导快照");
        ensure!(
            r.halo <= 64 && (r.tile.is_some() || r.halo == 0),
            "非法分块邻域"
        );
        if let Some(other) = r.compare_tile {
            ensure!(
                (64..=1024).contains(&other)
                    && r.cache_pilot > 0
                    && !r.verify_order
                    && Some(other) != r.tile,
                "分块尺寸验证需要独立先导和不同边长"
            );
        }
        ensure!(
            r.transmission_budget <= 16 && (r.transmission_budget == 0 || r.sample_interfaces),
            "额外透射预算需要常规界面采样，最多16次"
        );
        let dir = self.root.join(&r.name);
        ensure!(!dir.exists(), "任务名已使用");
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
        let fit = Orbit::fit(min, max, r.width as f32 / r.height as f32);
        let fit = if let Some(fov) = r.vertical_fov {
            fit.with_vertical_fov(fov)?
                .refit(min, max, r.width as f32 / r.height as f32)
        } else {
            fit
        };
        let camera = match (r.eye, r.target, r.orientation, r.orbit_distance) {
            (None, None, None, None) => fit,
            (Some(eye), Some(target), None, None) => fit.look_at(eye.into(), target.into())?,
            (Some(eye), None, Some(q), Some(distance)) => {
                fit.with_pose(eye.into(), glam::Quat::from_array(q), distance)?
            }
            _ => anyhow::bail!("指定 eye + target 或 eye + orientation + orbit_distance"),
        };
        let mut native = document.native_snapshot();
        apply_surfaces(&mut native, &r.surfaces)?;
        let size = r.tile.map_or([r.width, r.height], |t| [t, t]);
        clock.mark("camera_materials");
        let previous = self
            .gpu
            .lock()
            .map_err(|_| anyhow::anyhow!("设备池异常"))?
            .take();
        let resident = previous.is_some();
        let gpu = match previous {
            Some(gpu) => gpu,
            None => pollster::block_on(Gpu::new_async_with_factory(
                rayweft_view::cache::gpu_options(),
                self.provider.as_ref().map(|p| p.open),
                |_, _, _, _, _| {},
            ))?
            .into_fixed_view()?,
        };
        clock.mark("device");
        let light = if let Some(rig) = &self.rig {
            rayweft_view::trace::Illumination::Rig(rig.clone(), r.uniform_sky.unwrap_or(0.))
        } else {
            r.uniform_sky
                .map(rayweft_view::trace::Illumination::UniformSky)
                .unwrap_or_default()
        };
        let resolved = document.render_asset.as_deref().map(|a| PathBuf::from(a.uri()));
        let mut trace = Trace::open_lit(
            gpu,
            resolved.as_deref().unwrap_or(&self.input),
            camera,
            size,
            native.as_ref(),
            light,
        )?;
        let core = &mut trace.core;
        core.enable_static_contact_probe();
        if let Some(fast) = r.fast_bounce {
            core.fast_bounce = fast;
        }
        core.sample_interfaces = r.sample_interfaces;
        core.transmission_budget = r.transmission_budget;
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
        if let Some(t) = r.tile {
            core.path_film = true;
            let d = core.g.device.clone();
            std::fs::create_dir(&dir)?;
            ensure!(
                !core.g.merged || (r.halo == 0 && r.compare_tile.is_none()),
                "合并式 GPU 布局不支持带缓存换尺寸"
            );
            let mut pass_ms = Vec::new();
            let primary = crate::tiled_exr::TileLayout::new([r.width, r.height], t, r.halo)?;
            let count = primary.count();
            let mut passes = Vec::new();
            clock.mark("output_prepare");
            let ready = clock.last - started;
            if r.cache_pilot > 0 {
                core.begin_film_pilot([r.width, r.height])?;
                for _ in 0..r.cache_pilot {
                    ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
                    core.render(1, |_, _| {});
                }
                d.poll(wgpu::PollType::wait_indefinitely())?;
                core.freeze_film_cache()?;
                d.poll(wgpu::PollType::wait_indefinitely())?;
                clock.mark("cache_pilot");
            }
            let trained = clock.last - started;
            for second in
                [false, true]
                    .into_iter()
                    .take(if r.verify_order || r.compare_tile.is_some() {
                        2
                    } else {
                        1
                    })
            {
                let begin = clock.last;
                let mut pass = StageClock::new(begin);
                let mut wait = RenderWait::default();
                let t = if second {
                    r.compare_tile.unwrap_or(t)
                } else {
                    t
                };
                let layout = if second && r.compare_tile.is_some() {
                    crate::tiled_exr::TileLayout::new([r.width, r.height], t, r.halo)?
                } else {
                    primary
                };
                let count = layout.count();
                let side = layout.side();
                core.resize(side, side)?;
                d.poll(wgpu::PollType::wait_indefinitely())?;
                pass.mark("resize_sync");
                let temp = dir.join("partial.exr");
                let writer = crate::tiled_exr::TiledExr::new(&temp, layout)?;
                pass.mark("exr_open");
                // 尺寸在整个遍历中固定；清零和下一块首帧在同一队列有序执行。
                let film = crate::sample_film::SampleFilm::mean(&d, [side; 2])?;
                writer.pipeline(|send| {
                    for j in 0..count {
                        let i = if r.reverse_tiles ^ (second && r.verify_order) {
                            count - 1 - j
                        } else {
                            j
                        };
                        let region = layout.region(i).context("分块越界")?;
                        core.begin_film_window(region.origin(), [r.width, r.height])?;
                        pass.mark("tile_prepare");
                        for sample in 0..cap {
                            ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
                            let mut native = false;
                            core.render_with_inputs(1, None, |e, frame| {
                                if let Some((px, direct)) = frame.film {
                                    if sample == 0 && j > 0 {
                                        film.clear(e);
                                    }
                                    native = true;
                                    film.encode(&d, e, px, direct);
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
                std::fs::rename(
                    &temp,
                    dir.join(if !second {
                        "linear.exr"
                    } else if r.verify_order {
                        "opposite.exr"
                    } else {
                        "alternate.exr"
                    }),
                )?;
                pass.mark("exr_finish");
                pass_ms.push((pass.last - begin).as_secs_f64() * 1000.);
                clock.last = pass.last;
                for (&key, &ms) in &pass.stages {
                    *clock.stages.entry(key).or_default() += ms;
                }
                passes.push(json!({"edge":t,"tiles":count,"render_detail_ms":wait.breakdown(pass.stages["render"]),"render_wait_ms":pass.stages["render"],"stage_ms":pass.stages}));
            }
            let mut record = json!({"resident":resident,"render_wait_ms":passes[0]["render_wait_ms"],"passes":passes,"size":[r.width,r.height],"tile":t,"tiles":count,"vertical_fov":camera.vertical_fov(),"halo":r.halo,"compare_tile":r.compare_tile,"pass_ms":pass_ms,"cache_pilot":r.cache_pilot,"pilot_ms":(trained-ready).as_secs_f64()*1000.,"reverse":r.reverse_tiles,"frames":cap,"eye":camera.eye().to_array(),"target":r.target.unwrap_or_else(||(camera.eye()-camera.rotation()*glam::Vec3::Z*camera.distance()).to_array()),"orientation":camera.rotation().to_array(),"orbit_distance":camera.distance(),"uniform_sky":r.uniform_sky,"aperture":r.aperture,"surfaces":r.surfaces,"fast_bounce":core.fast_bounce,"transmission_budget":core.transmission_budget,"sample_interfaces":core.sample_interfaces,"bounce_cap":core.bounces,"seed":threert_render::rng_seed(),"approx":core.g.approx,"setup_ms":ready.as_secs_f64()*1000.,"linear":"native-path-mean-tiled"});
            if let Some(rig) = &self.rig {
                record["light_rig"] = light_record(rig, r.uniform_sky);
            }
            record["transport"] = transport_settings(core, r.cache_pilot > 0);
            record["scene_diagnostics"] = json!(scene_details);
            clock.finish(&mut record, started);
            std::fs::write(dir.join("result.json"), serde_json::to_vec_pretty(&record)?)?;
            *self.gpu.lock().map_err(|_| anyhow::anyhow!("设备池异常"))? = Some(trace.core.g);
            return Ok(Output::Json(record));
        }
        let film = if r.sample_stats {
            // 单帧有均值但无样本方差；SampleFilm::read 仅在 n>=2 时输出方差。
            core.path_film = true;
            Some(crate::sample_film::SampleFilm::with_guides(
                &core.g.device,
                size,
                r.signals,
                r.guides,
            )?)
        } else {
            None
        };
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
        let sampling = clock.last;
        let mut frames = 0u32;
        let budget = r
            .budget_ms
            .map(|ms| std::time::Duration::from_millis(ms.into()));
        let mut next_check = 1;
        let mut checks = 0u32;
        let mut synced = 0;
        for _ in 0..cap {
            ensure!(!stop.load(std::sync::atomic::Ordering::Acquire), "已取消");
            if let Some(film) = &film {
                let mut native = false;
                core.render_with_inputs(1, None, |e, frame| {
                    if let Some((px, direct)) = frame.film {
                        native = true;
                        film.encode(&d, e, px, direct);
                    }
                });
                ensure!(native, "样本统计不接受低分辨率重复采样");
            } else {
                core.render(1, |_, _| {});
            }
            frames += 1;
            if let Some(limit) = budget
                && frames == next_check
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
        std::fs::create_dir(&dir)?;
        clock.mark("output_prepare");
        if let Some(film) = film {
            let layers = film.read(&d, &core.g.queue, frames)?;
            clock.mark("readback");
            for (channel, rgb) in layers {
                exr(&dir, channel, size, rgb)?;
            }
        } else {
            let hdr = core.read_hdr()?;
            clock.mark("readback");
            exr(&dir, "linear", size, hdr)?;
        }
        clock.mark("exr_write");
        if r.signals && !r.sample_stats {
            let signals = core.read_signals()?;
            clock.mark("signals_readback");
            for (name, pixels) in ["diffuse", "specular", "emission"].into_iter().zip(signals) {
                exr(&dir, name, size, pixels)?;
            }
            clock.mark("signals_write");
        }
        let mut bytes = core.read_bgra()?;
        clock.mark("display_readback");
        for px in bytes.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        image::RgbaImage::from_raw(r.width, r.height, bytes)
            .context("显示缓冲尺寸不符")?
            .save(dir.join("display.png"))?;
        clock.mark("png_write");
        let mut record = json!({"name":r.name,"path":dir,"size":size,"render_detail_ms":wait.breakdown(clock.stages["render"]),"aperture":r.aperture,"pilot_frames":r.pilot_frames,"fast_bounce":core.fast_bounce,"transmission_budget":core.transmission_budget,"sample_interfaces":core.sample_interfaces,"bounce_cap":core.bounces,"uniform_sky":r.uniform_sky,"frames":frames,"surfaces":r.surfaces,"frame_cap":if budget.is_some(){r.frames}else{Some(cap)},"budget_ms":r.budget_ms,"eye":camera.eye().to_array(),"target":r.target.unwrap_or_else(||(camera.eye()-camera.rotation()*glam::Vec3::Z*camera.distance()).to_array()),"orientation":camera.rotation().to_array(),"orbit_distance":camera.distance(),"vertical_fov":camera.vertical_fov(),"bounds":[min.to_array(),max.to_array()],"resident":resident,"setup_ms":ready.as_secs_f64()*1000.,"pilot_ms":(sampling-started-ready).as_secs_f64()*1000.,"render_wait_ms":clock.stages["render"],"variance":r.sample_stats&&frames>=2,"approx":core.g.approx,"seed":threert_render::rng_seed(),"linear":if r.sample_stats{"native-path-mean-before-reconstruction-display-is-live"}else{"live-reconstructed-before-exposure"},"signals":r.signals});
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
        if let Some(rig) = &self.rig {
            record["light_rig"] = light_record(rig, r.uniform_sky);
        }
        record["guides"] = json!(r.guides);
        record["transport"] = transport_settings(core, false);
        record["scene_diagnostics"] = json!(scene_details);
        clock.finish(&mut record, started);
        std::fs::write(dir.join("result.json"), serde_json::to_vec_pretty(&record)?)?;
        *self.gpu.lock().map_err(|_| anyhow::anyhow!("设备池异常"))? = Some(trace.core.g);
        Ok(Output::Json(record))
    }
}
struct Cancel(Arc<std::sync::atomic::AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}
fn register(ctx: &Context, bus: &Arc<Commands>, host: &Arc<Host>) -> Result<()> {
    let host = host.clone();
    bus.register(
        ctx,
        "render_frame",
        "无窗口渲染固定模型：线性 EXR、显示 PNG 与可选分量；机位为世界坐标。",
        &[Source::Automation],
        move |r: Request| {
            let host = host.clone();
            async move {
                let permit = host
                    .gate
                    .clone()
                    .try_acquire_owned()
                    .context("已有渲染任务")?;
                let cancel = Cancel(Arc::default());
                let stop = cancel.0.clone();
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    host.render(r, &stop)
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
        let val = match key.as_str() {
            "signals" | "sample_stats" | "sample_interfaces" | "reverse_tiles" | "verify_order"
            | "guides" | "fast_bounce" => json!(true),
            "no_fast_bounce" => {
                job["fast_bounce"] = json!(false);
                continue;
            }
            "eye" | "target" | "aperture" | "orientation" => {
                let n = match key.as_str() {
                    "aperture" => 10,
                    "orientation" => 4,
                    _ => 3,
                };
                let mut v = vec![];
                for _ in 0..n {
                    v.push(take()?.parse::<f32>()?);
                }
                json!(v)
            }
            "surfaces" => {
                let s = std::fs::read_to_string(take()?)?;
                serde_json::from_str(s.trim_start_matches('\u{feff}'))?
            }
            "orbit_distance" | "uniform_sky" | "vertical_fov" => json!(take()?.parse::<f32>()?),
            "width"
            | "height"
            | "frames"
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
    if let Output::Json(record) = host.render(job, &Default::default())? {
        println!("{record}");
    }
    Ok(())
}
#[cfg(test)]
mod cli_tests {
    use super::*;
    #[test]
    fn time_budget_is_independent() {
        let limit = |s: &str| {
            parse_job(s.split_whitespace().map(str::to_owned))
                .unwrap()
                .frame_limit()
        };
        assert_eq!(limit("job").unwrap(), 64);
        assert_eq!(limit("job --budget-ms 5000").unwrap(), 1 << 24);
        assert_eq!(limit("job --budget-ms 5000 --frames 9").unwrap(), 9);
        assert!(limit("job --budget-ms 0").is_err());
        let ms = std::time::Duration::from_millis;
        assert_eq!(batch_size(128, ms(300), ms(5000)), 64);
        assert_eq!(batch_size(128, ms(4999), ms(5000)), 1);
    }
    #[test]
    fn stage_times_do_not_overlap() {
        let start = Instant::now();
        let mut clock = StageClock::new(start);
        for key in [
            "import",
            "pilot",
            "render",
            "readback",
            "render",
            "exr_write",
        ] {
            clock.mark(key);
        }
        let mut r = json!({});
        clock.finish(&mut r, start);
        let sum = r["stage_ms"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_f64().unwrap())
            .sum::<f64>();
        assert!((r["through_write_ms"].as_f64().unwrap() - sum).abs() < 1e-6);
        let wait = RenderWait(std::time::Duration::from_millis(3));
        assert_eq!(
            wait.breakdown(10.),
            json!({"host_submit_and_control":7.,"explicit_wait":3.})
        );
    }
    #[test]
    fn copied_camera() -> Result<()> {
        let cam = rayweft_view::camera::Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.)
            .with_pose(glam::Vec3::Y, glam::Quat::from_rotation_z(0.6), 2.)?;
        let args = format!("rolled {}", cam.frame_args([640, 480]));
        let pose = parse_job(args.split_whitespace().map(str::to_owned))?;
        assert_eq!(pose.orientation, Some(cam.rotation().to_array()));
        assert_eq!(pose.orbit_distance, Some(2.));
        assert!(pose.target.is_none());
        let r = parse_job(
            "office --eye -1 0 1 --target 0 2 3 --vertical-fov 40 --sample-stats --no-fast-bounce"
                .split_whitespace()
                .map(str::to_owned),
        )?;
        assert_eq!(r.eye, Some([-1., 0., 1.]));
        assert_eq!(r.vertical_fov, Some(40.));
        assert!(r.sample_stats);
        assert_eq!(r.fast_bounce, Some(false));
        assert!(parse_job(["test".into(), "--eye".into()].into_iter()).is_err());
        Ok(())
    }
}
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
