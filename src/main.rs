// stdio 会话独占 stdout，普通启动保留基准脚本依赖的输出。
macro_rules! println { ($($t:tt)*)=>{rayweft_view::diagnostic!($($t)*)} }
mod automation;
mod benchmark;
mod camera_options;
mod final_denoise;
mod headless;
mod input;
mod model_io;
mod model_queue;
mod photography;
mod placement;
mod render_session;
mod result_audit;
mod sample_film;
mod section_drop;
mod status;
mod surface_pick;
mod tiled_exr;
mod window_input;
use rayweft_view::view_tools::{ViewTools, ViewToolsPlugin};
fn fullscreen(window: &Window) {
    let next = window
        .fullscreen()
        .is_none()
        .then_some(winit::window::Fullscreen::Borderless(None));
    window.set_fullscreen(next);
}
mod browser;
mod export;
mod ies_drop;
mod selection_svg;
use rayweft_albedo_drop::{DropPlugin, ImageDrop};
use rayweft_material_api::{Edit as MaterialEdit, Materials};
use rayweft_material_panel::{PanelClient, PanelPlugin};
use rayweft_view::catalog::{Catalog, CatalogPlugin};
#[derive(Default)]
struct MaterialServices {
    bridge: Option<Arc<Bridge>>,
    panel: Option<Arc<PanelClient>>,
    dropper: Option<Arc<ImageDrop>>,
}
mod outliner;
mod panel;
mod panel_host;
mod tool_window;
mod window_group;
use rayweft_view::gizmos;
use window_group::InstanceTitle;
mod transform_panel;
use rayweft_view::environment::{Lighting, Panorama};
use rayweft_view::materials::{Bridge, MaterialPlugin};
mod present;
mod viewport;
use render_session::FrozenView;
fn save_png(path: &std::path::Path, img: image::RgbaImage) -> Result<()> {
    use std::io::Write;
    let mut out = std::io::BufWriter::new(std::fs::File::create_new(path)?);
    img.write_to(&mut out, image::ImageFormat::Png)?;
    out.flush()?;
    Ok(())
}
use anyhow::{Context as _, Result};
use cordis::{BoxError, Context, PreparedPlugin};
use rayweft_view::trace::Trace;
use rayweft_view::{
    camera::Orbit,
    import::{ImportPlugin, Importers},
    scene::{Document, RasterData},
};
use std::{path::PathBuf, sync::Arc, time::Instant};
use threert_render::gpu::Gpu;
use viewport::Viewport;
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalPosition},
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

struct Loaded {
    image_count: usize,
    path: PathBuf,
    document: Document,
    raster: RasterData,
    native: Option<rayweft_view::native::Snapshot>,
}
enum Message {
    Execute(automation::Dispatch),
    EnhancementReady,
    PhotoReady(photography::Built),
    Encoded(photography::Receipt),
    Disconnect,
    Material(u64, MaterialEdit),
    DropError(u64, String),
    Saved(u64, String),
    ImportStage(u64, &'static str),
    ImportBounds(u64, glam::Vec3),
    Texture(u64, usize, rayweft_view::preview::Albedo),
    Browser(u64, Result<browser::Reply>),
    Sky(u64, Result<Panorama>),
    Traced(u64, Result<Box<Trace>>),
    Device(viewport::Graphics),
    Engine(Box<Result<Gpu>>),
    Loaded(u64, Box<Result<Loaded>>),
}
struct ActiveModel {
    id: u64,
    render: u64,
    files: usize,
    triangles: u64,
    path: PathBuf,
    title: String,
    _document: Document,
    native: Option<rayweft_view::native::Snapshot>,
    camera: Orbit,
    min: glam::Vec3,
    max: glam::Vec3,
}
impl ActiveModel {
    /// 统一面板单张、机位批次和自动验收的冻结时刻。初始模型快照可能已经落后于编辑。
    fn activate_shot(
        &mut self,
        job: photography::Shot,
        physical: bool,
        editor: Option<&Trace>,
    ) -> Result<photography::ActiveShot> {
        photography::ActiveShot::new(job, physical, editor, &mut self._document, &self.path)
    }
    // 窗口另存和 MCP 在主线程取同一份快照。导航可能比 ECS 同步早一帧。
    fn export_snapshot(
        &mut self,
        only: Option<usize>,
        window: &Window,
    ) -> Result<rayweft_view::archive::Export> {
        let mut snapshot = self._document.export_snapshot(only)?;
        if only.is_none() {
            snapshot.set_view(self.camera, viewport_aspect(window))?;
        }
        Ok(snapshot)
    }
}
fn viewport_aspect(window: &Window) -> f32 {
    let size = window.inner_size();
    size.width.max(1) as f32 / size.height.max(1) as f32
}
#[derive(Default)]
struct Pointer {
    last: Option<PhysicalPosition<f64>>,
}
impl App {
    fn sync_tree(&mut self) {
        let Some(v) = self.view.as_mut() else { return };
        let o = &mut self.outliner;
        if v.panel
            .as_mut()
            .is_some_and(|p| std::mem::take(&mut p.tree_request))
        {
            o.open = !o.open;
        }
        let stamp = self
            .active
            .as_ref()
            .map(|m| (m.id, self.trees.revision(&m._document.world)));
        if o.stamp != stamp {
            if o.stamp.map(|s| s.0) != stamp.map(|s| s.0) {
                o.model = Default::default();
            }
            o.model.invalidate();
            o.stamp = stamp;
            // 重挂可能把当前节点移入折叠的组合。只在结构变化后重新展开路径。
            if let Some(m) = &mut self.active {
                let w = &mut m._document.world;
                if let Some(id) = self.trees.selected(w) {
                    o.model.reveal(self.trees.get(w), id);
                } else {
                    o.model.selected = None;
                }
                if let Some(p) = &mut v.panel {
                    p.transform.refresh = p.transform.open;
                }
            }
            self.windows.refresh("tree");
        }
    }
    fn select_node(&mut self, id: bevy_ecs::entity::Entity) -> anyhow::Result<bool> {
        let (Some(v), Some(m)) = (&mut self.view, &mut self.active) else {
            return Ok(false);
        };
        let w = &mut m._document.world;
        anyhow::ensure!(!w.contains_resource::<gizmos::Gesture>(), "请先结束拖动");
        self.trees.select(w, id)?;
        let tree = self.trees.get(w);
        let o = &mut self.outliner;
        if o.stamp != Some((m.id, tree.revision)) {
            o.model.invalidate();
            o.stamp = Some((m.id, tree.revision));
        }
        o.model.reveal(tree, id);
        self.windows.refresh("tree");
        let row = self.transforms.transform_row(w, id);
        let editable = row.is_some();
        if let Some(p) = &mut v.panel {
            p.transform.focus_entity(row);
            self.windows.refresh("properties");
            v.window.request_redraw();
        }
        Ok(editable)
    }
}
struct App {
    picking: Arc<rayweft_view::picking::Picking>,
    trees: Arc<rayweft_view::hierarchy::Trees>,
    outliner: outliner::Outliner,
    windows: panel_host::Host,
    modifiers: Arc<rayweft_view::transforms::modifiers::Modifiers>,
    gizmos: Arc<gizmos::Gizmos>,
    photometry: Arc<rayweft_view::light_rig::PhotometricLights>,
    transforms: Arc<rayweft_view::transforms::Transforms>,
    status: Arc<status::Status>,
    start: Instant,
    proxy: EventLoopProxy<Message>,
    importer: Arc<Importers>,
    catalog: Arc<Catalog>,
    tools: Arc<ViewTools>,
    overlays: Arc<rayweft_status_overlay::Overlays>,
    outlines: Arc<rayweft_outline::Outlines>,
    svg_slots: Arc<tokio::sync::Semaphore>,
    photography: Arc<photography::Photography>,
    materials: MaterialServices,
    window: Option<Arc<Window>>,
    view: Option<Viewport>,
    pending: Option<Loaded>,
    active: Option<ActiveModel>,
    generation: u64,
    load_started: Instant,
    import_task: Option<status::Task>,
    texture_task: Option<status::Task>,
    progress_tick: Instant,
    latest: Arc<std::sync::atomic::AtomicU64>,
    textures: Vec<(usize, rayweft_view::preview::Albedo)>,
    remaining: usize,
    texture_count: usize,
    texture_logged: bool,
    sky_id: u64,
    lighting: Option<Lighting>,
    rig: Option<Arc<rayweft_view::light_rig::Rig>>,
    loading: bool,
    imports: model_queue::Queue,
    section: section_drop::State,
    stress: Vec<PathBuf>,
    audit_output: Option<PathBuf>,
    audit_fixed_frames: Option<std::num::NonZeroU32>,
    switches: usize,
    pointer: Pointer,
    first: bool,
    smoke: bool,

    rt_smoke: bool,
    idle_test: bool,
    measure_open: bool,
    motion_pending: bool,
    frozen: Option<image::RgbaImage>,
    benchmark: Option<benchmark::OrbitRun>,
    motion_bench: Option<benchmark::selection::MotionRun>,
    input: input::Input,
    navigation: automation::navigation::Navigation,
    clock: automation::navigation::Clock,
    capture: bool,
    smoke_output: Option<PathBuf>,
    tracing: bool,
    parked: Option<Box<Trace>>,
    rt_frames: u32,
    prepare_test_frames: u32,
    shot_probe: result_audit::ShotProbe,
    frames: u32,
    error: Option<anyhow::Error>,
}
impl App {
    fn request(&mut self, request: browser::Request) {
        use browser::{Reply, Request};
        if matches!(&request, Request::Apply { .. }) {
            self.sky_id += 1;
        }
        let sky_id = self.sky_id;
        let request_id = request.id();
        let provider = self.catalog.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let r = match request {
                Request::List { refresh, .. } => provider.list(refresh).map(Reply::List),
                Request::Thumb { entry, .. } => provider.thumbnail(&entry).map(Reply::Thumb),
                Request::Apply {
                    name, resolution, ..
                } => provider.load(&name, &resolution).map(|map| {
                    let _ = proxy.send_event(Message::Sky(sky_id, Ok(map)));
                    Reply::Applied
                }),
            };
            let _ = proxy.send_event(Message::Browser(request_id, r));
        });
    }
    fn set_lighting(&mut self, next: Lighting) {
        // 后到的天球下载不得覆盖用户此刻新提交的灯光调整。
        self.sky_id += 1;
        if let Some(view) = &mut self.view
            && let Some(trace) = &mut view.trace
        {
            let changed = trace.environment(&next);
            if let Err(e) = changed {
                if let Some(previous) = &self.lighting {
                    let _ = trace.environment(previous);
                }
                view.window
                    .set_instance_title(&format!("Rayweft View · HDR: {e}"));
                return;
            }
            if matches!(changed, Ok(true))
                && let Some(model) = &mut self.active
                && let Err(e) = rayweft_view::materials::rebind(&mut model._document.world, trace)
            {
                eprintln!("恢复材质：{e}");
            }
            view.invalidate();
        }
        if let Some(w) = &self.window {
            w.set_instance_title(&format!(
                "Rayweft View · {} · {:.0}° · 照明亮度 {:+.1} 档 · Sun {:.1}",
                next.map.name, next.yaw, next.ev, next.key
            ));
        }
        self.lighting = Some(next);
        self.windows.refresh("environment");
    }
    fn open(&mut self, path: PathBuf) {
        if Panorama::accepts(&path) {
            self.sky_id += 1;
            let id = self.sky_id;
            let proxy = self.proxy.clone();
            let work = self.status.begin("解码 HDR 天球");
            std::thread::spawn(move || {
                let _work = work;
                let result = Panorama::load(&path);
                let _ = proxy.send_event(Message::Sky(id, result));
            });
            return;
        }
        self.enqueue(path, true);
    }
    fn start_import(&mut self, path: PathBuf) {
        self.generation += 1;
        self.load_started = Instant::now();
        self.import_task = Some(self.status.begin("读取模型与材质"));
        self.texture_task = None;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
        self.latest
            .store(self.generation, std::sync::atomic::Ordering::Release);
        self.textures.clear();
        self.texture_logged = false;
        self.remaining = 0;
        self.texture_count = 0;
        self.pending = None;
        self.loading = true;
        let generation = self.generation;
        let append = self.imports.append;
        let placement = self.imports.preview.is_some();
        let proxy = self.proxy.clone();
        let importer = self.importer.clone();
        let latest = self.latest.clone();
        if let Some(window) = &self.window {
            window.set_instance_title("Rayweft View · Loading…");
        }
        std::thread::spawn(move || {
            let load = || -> Result<Loaded> {
                let bounds = |size| {
                    let _ = proxy.send_event(Message::ImportBounds(generation, size));
                };
                let mut document = importer.open_progressive(
                    &path,
                    &|label| {
                        let _ = proxy.send_event(Message::ImportStage(generation, label));
                    },
                    placement.then_some(&bounds),
                )?;
                let extraction = Instant::now();
                let raster = document.extract()?;
                println!(
                    "extract={:?} unique_vertices={} unique_indices={} instances={} batches={} triangles={}",
                    extraction.elapsed(),
                    raster.vertices.len(),
                    raster.indices.len(),
                    raster.transforms.len(),
                    raster.batches.len(),
                    raster.triangles
                );
                Ok(Loaded {
                    image_count: document.images.len(),
                    native: if append {
                        None
                    } else {
                        document.native_snapshot()
                    },
                    path,
                    document,
                    raster,
                })
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(load))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("invalid model: decoder failed")));
            // 导入阶段已解析全部纹理。这里仅移交底色上传句柄，文档继续持有其资源。
            let images = result
                .as_ref()
                .ok()
                .map(|model| model.document.images.clone());
            // 先将计数和场景入队，再派发每张图；同一事件队列内的消费者始终先建立代次。
            if proxy
                .send_event(Message::Loaded(generation, Box::new(result)))
                .is_err()
            {
                return;
            }
            let Some(images) = images.filter(|maps| !maps.is_empty()) else {
                return;
            };
            for (key, img) in images {
                if latest.load(std::sync::atomic::Ordering::Acquire) != generation
                    || proxy
                        .send_event(Message::Texture(generation, key, img))
                        .is_err()
                {
                    break;
                }
            }
        });
    }
    fn fail(&mut self, el: &ActiveEventLoop, e: anyhow::Error) {
        self.error = Some(e);
        el.exit();
    }
    fn model_error(&mut self, el: &ActiveEventLoop, e: anyhow::Error) {
        if self.smoke {
            self.fail(el, e);
            return;
        }
        eprintln!("{e:#}");
        if let Some(w) = &self.window {
            w.set_instance_title(&format!("Rayweft View · {e} · Drop another model"));
            w.request_redraw();
        }
    }
    // 同一时刻只允许一个构建任务。拖放切换时旧结果仅提供可复用的 GPU 核心。
    fn build_rt(&mut self) {
        let (Some(view), Some(model)) = (&mut self.view, &self.active) else {
            return;
        };
        // 显示模式不拥有设备生命周期；首帧后准备管线，允许稍后切换。
        if self.tracing || (self.smoke && !self.rt_smoke) {
            return;
        }
        if self.parked.is_none() && view.gpu.is_none() {
            return;
        }
        let lighting = self.lighting.clone();
        let rig = self.rig.clone();
        let prior = self.parked.take();
        let gpu = view.gpu.take();
        let (id, path, camera) = (model.render, model.path.clone(), model.camera);
        let mut native = model.native.clone();
        let calibration = self
            .rt_smoke
            .then(|| std::env::var_os("RAYWEFT_TEST_SURFACES"))
            .flatten();
        let render_asset = model._document.render_asset.clone();
        let size = view.window.inner_size();
        let dims = [size.width.max(1), size.height.max(1)];
        let proxy = self.proxy.clone();
        self.tracing = true;
        let work = self.status.begin("准备场景与光追管线");
        view.window
            .set_instance_title(&format!("{} · Preview → RT…", model.title));
        std::thread::spawn(move || {
            let path = render_asset
                .as_deref()
                .map(|p| PathBuf::from(p.uri()))
                .unwrap_or(path);
            // 同一设备从 LiveCore 创建到第一帧预热只需一次持久化。
            // 作用域在后台结束，失败路径也不会把变体保存永久禁用。
            let batch = prior
                .as_ref()
                .map(|t| &t.core.g)
                .or(gpu.as_ref())
                .and_then(Gpu::pipeline_batch);
            let started = Instant::now();
            let build = || -> Result<Box<Trace>> {
                if let Some(mut trace) = prior {
                    trace.reopen_lit(
                        &path,
                        camera,
                        dims,
                        native.as_ref(),
                        rig.map(|r| rayweft_view::trace::Illumination::Rig(r, 0.))
                            .unwrap_or_default(),
                    )?;
                    Ok(trace)
                } else {
                    let illumination = if let Some(r) = rig {
                        rayweft_view::trace::Illumination::Rig(r, 0.)
                    } else if let Some(path) = calibration {
                        let surfaces: Vec<headless::SurfaceBinding> =
                            serde_json::from_slice(&std::fs::read(path)?)?;
                        headless::apply_surfaces(&mut native, &surfaces)?;
                        rayweft_view::trace::Illumination::UniformSky(1.)
                    } else {
                        Default::default()
                    };
                    Ok(Box::new(Trace::open_lit(
                        gpu.context("RT device unavailable")?,
                        &path,
                        camera,
                        dims,
                        native.as_ref(),
                        illumination,
                    )?))
                }
            };
            // 建场和管线编译留在后台。相机、灯光及文档绑定完成后，由 RenderSession
            // 提交第一帧；不能在临时机位上先写一次历史、缓存和随机序列。
            let prepare = || -> Result<Box<Trace>> {
                println!("rt_phase=construct generation={id}");
                let mut trace = build()?;
                println!("rt_phase=constructed generation={id}");
                if let Some(sky) = lighting {
                    trace.environment(&sky)?;
                }
                let constructed = started.elapsed();
                if std::env::var_os("THREERT_GPU_TIMING").is_some() {
                    println!("scene_timings={:?}", trace.core.load_timings());
                }
                work.stage("保存管线缓存");
                drop(batch);
                println!(
                    "rt_build={constructed:?} persist={:?}",
                    started.elapsed() - constructed
                );
                Ok(trace)
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(prepare))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("RT initialization panicked")));
            drop(work);
            let _ = proxy.send_event(Message::Traced(id, result));
        });
    }
    // 模型可能在首次重绘之前已解码。正常窗口先提交一次定位框，
    // 隐藏、最小化或交换链暂不可用时仍允许加载结束。拖动期间等待松手。
    fn commit_import(&mut self, el: &ActiveEventLoop) {
        if self.pending.is_none() || self.view.is_none() {
            return;
        }
        if let Some(p) = self.imports.preview
            && !p.can_commit(
                self.imports
                    .ready_at
                    .map(|t| t.elapsed())
                    .unwrap_or_default(),
            )
        {
            return;
        }
        self.loading = false;
        if let Err(e) = self.activate() {
            self.remaining = 0;
            self.texture_task = None;
            self.textures.clear();
            self.imports.failed = Some(format!("{e:#}"));
            self.model_error(el, e);
        }
        self.imports.preview = None;
        self.imports.ready_at = None;
        if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
            panel.placement = None;
        }
    }
    fn activate(&mut self) -> Result<()> {
        if self.imports.append && self.pending.is_some() {
            automation::stop_animation(self)?;
        }
        // GPU 与文件解析并行完成。新网格成功上传后再替换当前文档。
        let Some(view) = &mut self.view else {
            return Ok(());
        };
        let Some(Loaded {
            native,
            mut document,
            mut raster,
            path,
            image_count: _,
        }) = self.pending.take()
        else {
            return Ok(());
        };
        self.import_task = None;
        if let Some(p) = self.imports.preview {
            anyhow::ensure!(
                self.active
                    .as_ref()
                    .is_some_and(|m| m.id == p.anchor.document),
                "放置目标场景已切换"
            );
            p.anchor.place(&mut document, &mut raster)?;
        }
        let mut mesh = view.prepare_mesh(&raster)?;
        let append = self.imports.append;
        if append {
            let m = self.active.as_mut().context("追加需要已有文档")?;
            let ids = m._document.append(document)?;
            mesh.rekey(&ids);
            m.native = m._document.native_snapshot();
            m.render = self.generation;
            m.files += 1;
            m.triangles += raster.triangles;
            m.min = m.min.min(raster.min);
            m.max = m.max.max(raster.max);
            m.title = format!(
                "{} · {} 个模型 · {} triangles — Rayweft View",
                m.path.file_name().unwrap_or_default().to_string_lossy(),
                m.files,
                m.triangles
            );
        } else {
            let (min, max) = (raster.min, raster.max);
            let fit = Orbit::fit(min, max, viewport_aspect(&view.window));
            let camera = document.views().initial(fit, None)?;
            let title = format!(
                "{} · {} triangles — Rayweft View",
                path.file_name().unwrap_or_default().to_string_lossy(),
                raster.triangles
            );
            if let Some(panel) = &mut view.panel {
                panel.material = Default::default();
                panel.photo = Default::default();
                panel.transform = Default::default();
            }
            if let Some(b) = &self.materials.bridge {
                b.clear();
            }
            self.transforms.attach_camera(&mut document.world, camera);
            self.active = Some(ActiveModel {
                render: self.generation,
                files: 1,
                triangles: raster.triangles,
                id: self.generation,
                path: path.clone(),
                title,
                _document: document,
                native,
                camera,
                min,
                max,
            });
            self.imports.remembered = false;
        }
        view.install_mesh(mesh, append);
        for (key, img) in self.textures.drain(..) {
            view.texture(key, &img)?;
        }
        self.first = true;
        self.rt_frames = 0;
        view.cancel_shot("模型已切换");
        if let Some(old) = view.trace.take().or_else(|| view.detached.take()) {
            self.parked = Some(old);
        }
        view.invalidate();
        if let Some(m) = self.active.as_ref() {
            view.window
                .set_instance_title(&format!("{} · Preview", m.title));
        }
        Ok(())
    }
}
impl ApplicationHandler<Message> for App {
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.windows.clear();
        // 此时事件线程仍可操作原生窗口。不要等 Cordis 服务和 GPU 驱动析构完才响应关闭。
        if let Some(window) = self.window.take() {
            window.set_visible(false);
            if self.smoke {
                println!("window_hidden={:?}", self.start.elapsed());
            }
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.commit_import(el);
        self.advance_imports();
        if el.exiting() {
            return;
        }
        // 时间片和提交数都有上限。长帧结束即交还控制，先处理输入和后台回执。
        let mut running = false;
        let mut probe_wake = None;
        if let (Some(view), Some(model)) = (&mut self.view, &mut self.active)
            && view.shot.is_some()
        {
            let start = Instant::now();
            running = view.shot_ready(&self.proxy);
            let submitted = running;
            for _ in 0..4 {
                if !running {
                    break;
                }
                view.advance_shot(model.id);
                if self.rt_smoke {
                    self.shot_probe.after_submission(view, &mut model.camera);
                }
                running = view.shot_ready(&self.proxy);
                if start.elapsed() >= std::time::Duration::from_millis(6) {
                    break;
                }
            }
            // 一次时间片只通知一次，读数包含本片最后一次提交。
            if submitted {
                view.flush_shot_progress();
            }
            view.collect_enhancement(&mut model._document.world);
            if self.rt_smoke {
                match self.shot_probe.after_slice(view, running) {
                    Ok(wake) => probe_wake = wake,
                    Err(e) => return self.fail(el, e),
                }
            }
        }
        self.sync_tree();
        self.sync_windows(el);
        let busy = self.status.busy();
        let now = Instant::now();
        if busy && now >= self.progress_tick {
            if let Some(view) = &self.view {
                view.window.request_redraw();
            }
            self.progress_tick = now + std::time::Duration::from_millis(100);
        }
        use winit::event_loop::ControlFlow;
        let deadline = busy
            .then_some(self.progress_tick)
            .into_iter()
            .chain(probe_wake)
            .chain(self.section_tick(now))
            .min();
        el.set_control_flow(if running {
            ControlFlow::Poll
        } else {
            deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
        });
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        match el.create_window(
            window_group::attributes("Rayweft View · 拖入模型或打开文件")
                .with_active(!self.smoke && self.motion_bench.is_none())
                .with_resizable(self.motion_bench.is_none())
                .with_inner_size(if self.benchmark.is_some() || self.motion_bench.is_some() {
                    winit::dpi::Size::Physical(winit::dpi::PhysicalSize::new(1920, 1080))
                } else {
                    LogicalSize::new(1100., 720.).into()
                }),
        ) {
            Ok(w) => {
                self.window = Some(Arc::new(w));
                if self.measure_open {
                    println!("window_us={}", self.start.elapsed().as_micros());
                }
            }
            Err(e) => self.fail(el, e.into()),
        }
    }
    fn user_event(&mut self, el: &ActiveEventLoop, event: Message) {
        if matches!(
            &event,
            Message::Saved(..)
                | Message::DropError(..)
                | Message::Material(..)
                | Message::Traced(..)
        ) {
            self.windows.refresh("material");
        }
        match event {
            Message::Execute(work) => {
                work(self);
                return;
            }
            Message::PhotoReady(built) => {
                if let Some(view) = &mut self.view {
                    view.scene_built(built);
                }
                return;
            }
            Message::EnhancementReady => {
                if let Some(view) = &self.view {
                    view.window.request_redraw();
                }
                return;
            }
            Message::Encoded(receipt) => {
                let Some(view) = &mut self.view else {
                    return;
                };
                view.writer.acknowledge();
                let same = self
                    .active
                    .as_ref()
                    .is_some_and(|m| m.id == receipt.document);
                if self.rt_smoke {
                    println!(
                        "audit_encoded={} same_document={same}",
                        receipt.stamp.version
                    );
                    if receipt.failed {
                        return self.fail(el, anyhow::anyhow!(receipt.message));
                    }
                    if let Err(e) = self.shot_probe.encoded(view, receipt.stamp, self.rt_frames) {
                        return self.fail(el, e);
                    }
                    if let Some(audit) = &view.audit
                        && audit.encoding()
                        && !view.writer.busy()
                    {
                        if let Err(e) = audit.finish(receipt.stamp) {
                            return self.fail(el, e);
                        }
                        self.frames = 4;
                        el.exit();
                        return;
                    }
                }
                // 旧文档的回执仍释放配额，但绝不更新新文档的成功状态或改写其进度。
                if same && let Some(panel) = &mut view.panel {
                    if receipt.tool {
                        panel.tools.message = Some(receipt.message);
                        self.windows.refresh("tools");
                    } else {
                        panel.photo.written(receipt.message, receipt.failed);
                        self.windows.refresh("photo");
                    }
                }
                view.window.request_redraw();
                return;
            }
            Message::Disconnect => {
                el.exit();
                return;
            }
            Message::Saved(id, msg) => {
                if self.active.as_ref().is_some_and(|m| m.id == id)
                    && let Some(v) = &mut self.view
                {
                    v.window.set_instance_title(&msg);
                    if let Some(p) = &mut v.panel {
                        p.material.status = Some(msg);
                        p.material.error = None;
                    }
                    v.window.request_redraw();
                }
                return;
            }
            Message::DropError(id, msg) => {
                if let Some(view) = &mut self.view
                    && self.active.as_ref().is_some_and(|m| m.id == id)
                {
                    view.window.set_instance_title(&msg);
                    if let Some(p) = &mut view.panel {
                        p.material.error = Some(msg);
                    }
                    view.window.request_redraw();
                }
                return;
            }
            Message::Material(id, cmd) => {
                if let (Some(view), Some(model)) = (&mut self.view, &mut self.active)
                    && model.id == id
                {
                    #[cfg(windows)]
                    if matches!(
                        cmd,
                        MaterialEdit::SaveModel
                            | MaterialEdit::ExportBundle
                            | MaterialEdit::ExportText
                            | MaterialEdit::SaveMaterial(_)
                            | MaterialEdit::LoadMaterial(_)
                            | MaterialEdit::PickMap(_, _)
                    ) {
                        if let Err(e) = material_file(
                            model,
                            cmd,
                            &view.window,
                            self.proxy.clone(),
                            self.importer.textures.clone(),
                        ) {
                            view.window.set_instance_title(&e.to_string());
                            if let Some(p) = &mut view.panel {
                                p.material.error = Some(e.to_string());
                            }
                        }
                        return;
                    }
                    let target = match &cmd {
                        MaterialEdit::Albedo { index, .. } => Some(*index),
                        _ => None,
                    };
                    let err = self
                        .materials
                        .bridge
                        .as_ref()
                        .zip(view.trace.as_mut())
                        .context("材质编辑需要已就绪的渲染材质服务")
                        .and_then(|(b, trace)| {
                            b.execute(id, &mut model._document.world, trace, cmd)
                        })
                        .err()
                        .map(|e| e.to_string());
                    if let Some(msg) = &err {
                        view.window.set_instance_title(msg);
                    } else if target.is_some() {
                        view.window.set_instance_title("已替换固有色贴图");
                    }
                    if let Some(p) = &mut view.panel {
                        if target.is_some() {
                            p.material.select(target);
                        }
                        p.material.error = err;
                    }
                    view.invalidate();
                }
                return;
            }
            Message::Browser(id, r) => {
                if let Some(view) = &mut self.view
                    && let Some(panel) = &mut view.panel
                {
                    panel.browser.reply(self.windows.context("browser"), id, r);
                    self.windows.refresh("browser");
                }
                return;
            }
            Message::Sky(id, result) => {
                if id == self.sky_id {
                    match result {
                        Ok(map) => {
                            self.set_lighting(Lighting::new(map));
                            if let Some(view) = &mut self.view {
                                view.toggle_panel(true);
                            }
                        }
                        Err(e) => self.model_error(el, e),
                    }
                }
                return;
            }
            Message::Traced(id, result) => {
                self.tracing = false;
                let (Some(view), Some(model)) = (&mut self.view, &mut self.active) else {
                    return;
                };
                match result {
                    Ok(mut trace) => {
                        if model.render != id {
                            self.parked = Some(trace);
                            self.build_rt();
                            return;
                        }
                        if let Err(e) = trace
                            .attach_lights(&mut model._document.world)
                            .and_then(|_| {
                                trace.attach_camera(&mut model._document.world, model.camera)
                            })
                            .and_then(|_| {
                                trace
                                    .attach_photometry(&mut model._document.world)
                                    .map(drop)
                            })
                        {
                            self.model_error(el, e);
                            return;
                        }
                        let world = &mut model._document.world;
                        let bound = if let Some(b) = &self.materials.bridge {
                            b.start(model.id, world, &mut trace)
                        } else {
                            rayweft_view::materials::bind_imported(world, &mut trace)
                        };
                        if let Err(e) = bound {
                            self.model_error(el, e);
                            return;
                        }
                        if let Err(e) =
                            view.attach_scene(trace, &model._document.world, model.native.is_some())
                        {
                            self.model_error(el, e);
                            return;
                        }
                        if view.raster_only() {
                            view.window.set_instance_title(
                                "光栅预览 · 单体模型未绑定节点，光追出图已停用",
                            );
                            view.invalidate();
                            return;
                        }
                        if let Some(panel) = &mut view.panel {
                            panel.transform.refresh = panel.transform.open;
                        }
                        view.invalidate();
                        if let Some(lighting) = self.lighting.clone() {
                            self.set_lighting(lighting);
                            return;
                        }
                        if view.enabled {
                            view.window
                                .set_instance_title(&format!("{} · RT", model.title));
                        }
                        view.window.request_redraw();
                    }
                    Err(e) => {
                        if model.render != id {
                            self.build_rt();
                            return;
                        }
                        return self.fail(el, e.context("光追场景构建失败，未切换渲染后端"));
                    }
                }
                return;
            }
            Message::Engine(result) => {
                let Some(view) = &mut self.view else {
                    return self.fail(
                        el,
                        (*result)
                            .err()
                            .unwrap_or_else(|| anyhow::anyhow!("device notification missing")),
                    );
                };
                match *result {
                    Ok(gpu) => {
                        view.transfer_gate = Some(gpu.transfer_gate());
                        view.gpu = Some(gpu);
                        if !self.first && self.active.is_some() {
                            self.build_rt();
                        }
                    }
                    Err(e) => return self.fail(el, e.context("硬件光追初始化失败")),
                }
                return;
            }
            Message::Device(gpu) => {
                let view = self.window.clone().context("window missing").and_then(|w| {
                    let proxy = self.proxy.clone();
                    Viewport::new(
                        w,
                        gpu,
                        self.overlays.for_window(),
                        self.outlines.layer(),
                        move |receipt| {
                            let _ = proxy.send_event(Message::Encoded(receipt));
                        },
                    )
                });
                match view {
                    Ok(mut v) => {
                        if self.lighting.is_some() {
                            v.toggle_panel(true);
                        }
                        self.view = Some(v);
                    }
                    Err(e) => return self.fail(el, e),
                }
                println!("device+surface={:?}", self.start.elapsed());
            }
            Message::Texture(id, key, img) => {
                if id != self.generation || self.remaining == 0 {
                    return;
                }
                self.remaining -= 1;
                if let Some(task) = &self.texture_task {
                    task.count(self.texture_count - self.remaining, self.texture_count);
                }
                if let Some(view) = &mut self.view
                    && self.active.as_ref().is_some_and(|m| m.render == id)
                {
                    if let Err(e) = view.texture(key, &img) {
                        return self.fail(el, e);
                    }
                } else {
                    self.textures.push((key, img));
                }
                if self.remaining == 0 {
                    self.texture_task = None;
                    println!(
                        "albedo_upload_ready={:?} maps={}",
                        self.start.elapsed(),
                        self.texture_count
                    );
                }
                return;
            }
            Message::ImportBounds(id, size) => {
                if id == self.generation
                    && self.loading
                    && let Some(p) = &mut self.imports.preview
                {
                    p.dimensions(size, false);
                    if let Some(v) = &self.view {
                        v.window.request_redraw();
                    }
                }
                return;
            }
            Message::ImportStage(id, label) => {
                if id == self.generation
                    && self.loading
                    && let Some(task) = &self.import_task
                {
                    task.stage(label);
                }
            }
            Message::Loaded(id, result) => {
                if id != self.generation {
                    return;
                }
                match *result {
                    Ok(model) => {
                        if let Some(p) = &mut self.imports.preview {
                            p.dimensions(model.raster.max - model.raster.min, true);
                            self.imports.ready_at = Some(Instant::now());
                            if let Some(v) = &self.view {
                                v.window.request_redraw();
                            }
                        }
                        self.remaining = model.image_count;
                        self.texture_count = model.image_count;
                        if let Some(task) = &self.import_task {
                            task.stage("上传模型预览");
                        }
                        self.texture_task =
                            (model.image_count > 0).then(|| self.status.begin("加载贴图"));
                        self.pending = Some(model);
                    }
                    Err(e) => {
                        self.loading = false;
                        self.imports.preview = None;
                        if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
                            panel.placement = None;
                        }
                        self.imports.failed = Some(format!("{e:#}"));
                        self.import_task = None;
                        return self.model_error(el, e);
                    }
                }
                println!("geometry={:?}", self.start.elapsed());
            }
        }
        self.commit_import(el);
    }
    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // 工具窗事件必须先按窗口分流，尤其是关闭、焦点及缩放。
        if self.window.as_ref().is_none_or(|main| main.id() != id) {
            if let Err(e) = self.tool_event(id, event) {
                eprintln!("工具窗: {e}");
            }
            return;
        }
        // 自动取证窗口的镜头由脚本驱动；物理鼠标和按键留给正常的交互窗口。
        if self.rt_smoke
            && self.view.as_ref().is_some_and(|v| v.audit.is_some())
            && matches!(
                event,
                WindowEvent::CursorMoved { .. }
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::KeyboardInput { .. }
            )
        {
            return;
        }
        if self.section_event(&event) {
            return;
        }
        match self.route_input(&event) {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => {
                if let Some(w) = &self.window {
                    w.set_instance_title(&format!("操作失败：{e:#}"));
                }
                return;
            }
        }
        match event {
            WindowEvent::CloseRequested => {
                el.exit();
            }
            WindowEvent::DroppedFile(path) => {
                if path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("ies"))
                {
                    if let Err(e) = self.drop_ies(path)
                        && let Some(win) = &self.window
                    {
                        win.set_instance_title(&format!("IES：{e:#}"));
                    }
                    return;
                }
                if let Some(plugin) = self.materials.dropper.clone()
                    && self.importer.textures.accepts_path(&path)
                {
                    if let (Some(view), Some(model)) = (&self.view, &mut self.active) {
                        if view.trace.is_none() || self.loading {
                            view.window
                                .set_instance_title("请等待光追材质就绪再拖放图片");
                            return;
                        }
                        let size = view.window.inner_size();
                        let Some((x, y)) = drop_position(&view.window, self.pointer.last) else {
                            view.window.set_instance_title("无法获取拖放位置");
                            return;
                        };
                        let hit = match model.pick_surface(&self.picking, size, [x, y]) {
                            Ok(Some(hit)) => hit,
                            Ok(None) => {
                                view.window.set_instance_title("请将图片拖到模型表面");
                                return;
                            }
                            Err(e) => {
                                view.window.set_instance_title(&format!("图片拖放：{e:#}"));
                                return;
                            }
                        };
                        let Some(index) = hit.material_row else {
                            view.window.set_instance_title("目标表面的材质槽尚未就绪");
                            return;
                        };
                        let id = model.id;
                        let proxy = self.proxy.clone();
                        let catalog = self.importer.textures.clone();
                        view.window.set_instance_title("正在解码固有色贴图…");
                        rayon::spawn(move || {
                            if let Err(e) = plugin.load(id, index, &path, |path| {
                                Ok(catalog.snapshot()?.load(path)?.pixels().clone())
                            }) {
                                let _ = proxy.send_event(Message::DropError(id, format!("{e:#}")));
                            }
                        });
                    }
                    return;
                }
                let pixel = self
                    .view
                    .as_ref()
                    .and_then(|v| drop_position(&v.window, self.pointer.last));
                let anchor = match (self.active.is_some(), pixel) {
                    (true, Some((x, y))) => match self.anchor([x, y]) {
                        Ok(a) => Some(a),
                        Err(e) => return self.model_error(el, e),
                    },
                    _ => None,
                };
                self.enqueue_at(path, false, anchor);
            }
            WindowEvent::Resized(_) | WindowEvent::Occluded(false) => {
                if let Some(v) = &mut self.view {
                    v.resize();
                }
            }
            WindowEvent::RedrawRequested => {
                automation::panel_tick(self);
                if let Some(view) = &mut self.view {
                    let tasks = self.status.snapshot();
                    if view.panel.is_none()
                        && self.active.is_none()
                        && (self.loading || !tasks.is_empty())
                    {
                        view.toggle_panel(true);
                        if let Some(p) = &mut view.panel {
                            p.open = false;
                        }
                    }
                    if let Some(panel) = &mut view.panel {
                        panel.placement = self.imports.preview;
                        panel
                            .texture_plugins
                            .get_or_insert_with(|| self.importer.textures.clone());
                        panel.tasks = tasks;
                        panel.loading_only = self.active.is_none();
                    }
                    if self.active.is_none() {
                        if let Err(e) = view.present_loading() {
                            return self.fail(el, e);
                        }
                        return;
                    }
                }
                let (Some(view), Some(model)) = (&mut self.view, &mut self.active) else {
                    return;
                };
                let size = view.window.inner_size();
                if self.measure_open && self.tracing {
                    println!("preview_begin={:?}", self.start.elapsed());
                }
                if self.rt_smoke
                    && self.rt_frames == 0
                    && view.trace.is_some()
                    && let Ok(json) = std::env::var("RAYWEFT_TEST_CAMERA")
                {
                    let pose = serde_json::from_str::<([f32; 3], [f32; 3], f32)>(&json)
                        .map_err(anyhow::Error::from)
                        .and_then(|(eye, target, fov)| {
                            model
                                .camera
                                .look_at(eye.into(), target.into())?
                                .with_vertical_fov(fov)
                        });
                    match pose {
                        Ok(camera) => model.camera = camera,
                        Err(err) => return self.fail(el, err),
                    }
                }
                view.sync_enhancement(&mut model._document.world, model.id, &self.proxy);
                match view.present(
                    model.id,
                    &model._document.world,
                    &model.camera,
                    self.windows.registered("material"),
                ) {
                    Err(e) => self.fail(el, e),
                    Ok(false) => {
                        // 失败的帧不会 present，但仍须交还插件失败状态，禁止下一轮自动重试。
                        view.collect_enhancement(&mut model._document.world);
                    }
                    Ok(true) => {
                        if self.rt_smoke
                            && let Err(e) = self.shot_probe.presented(view)
                        {
                            return self.fail(el, e);
                        }
                        if let Some(p) = &mut self.imports.preview
                            && view.panel.is_some()
                        {
                            p.presented = true;
                        }
                        view.collect_enhancement(&mut model._document.world);
                        if self.measure_open && self.tracing {
                            println!("preview_end={:?}", self.start.elapsed());
                        }
                        // 同步屏障会扰动后续流水线，因此只在独立的测量模式下插入。
                        if self.measure_open {
                            let rt = view.enabled && view.trace.is_some();
                            let textured = !self.texture_logged
                                && self.texture_count > 0
                                && self.remaining == 0
                                && !rt;
                            if self.first
                                || self.motion_pending
                                || textured
                                || (rt && self.rt_frames == 0)
                            {
                                if let Err(e) = view.finish_measurement() {
                                    return self.fail(el, e);
                                }
                                let us = self.start.elapsed().as_micros();
                                if self.motion_pending {
                                    println!("motion_gpu_us={us}");
                                    self.motion_pending = false;
                                }
                                if self.first {
                                    println!("model_gpu_us={us}");
                                    model.camera.rotate(8., 0.);
                                    self.motion_pending = true;
                                    view.window.request_redraw();
                                }
                                if textured {
                                    println!("albedo_gpu_us={us}");
                                }
                                if rt && self.rt_frames == 0 {
                                    println!("rt_gpu_us={us}");
                                }
                            }
                        }
                        if !self.texture_logged
                            && self.texture_count > 0
                            && self.remaining == 0
                            && model.render == self.generation
                            && view.trace.is_none()
                        {
                            if !self.stress.is_empty() {
                                println!(
                                    "switch_albedo_us={} generation={}",
                                    self.load_started.elapsed().as_micros(),
                                    model.id
                                );
                            }
                            self.texture_logged = true;
                            println!("albedo_present_submitted={:?}", self.start.elapsed());
                        }
                        let first_preview = self.first;
                        if self.first {
                            self.first = false;
                            println!("first_present_submitted={:?}", self.start.elapsed());
                            // 把字体和 GUI 管线的初始化放到首个模型帧提交之后。
                            if view.panel.is_none() {
                                view.toggle_panel(true);
                                if let Some(panel) = &mut view.panel {
                                    panel.open = false;
                                }
                            }
                        }
                        if view.trace.is_some() && view.enabled {
                            if self.rt_smoke
                                && self.rt_frames == 0
                                && let Ok(mode) = std::env::var("RAYWEFT_TEST_PREPARE")
                            {
                                self.prepare_test_frames += 1;
                                let n = self.prepare_test_frames;
                                if mode == "resize" && (n == 3 || n == 9) {
                                    let (width, height) = if n == 3 {
                                        (960u32, 640u32)
                                    } else {
                                        (1001, 673)
                                    };
                                    let _ = view.window.request_inner_size(
                                        winit::dpi::PhysicalSize::new(width, height),
                                    );
                                    println!("nr_resize_request={width}x{height}");
                                }
                                if mode == "cancel" && (n == 2 || n == 4) {
                                    if let Some(panel) = view.panel.as_mut() {
                                        panel.request_enhancement = Some(n == 4);
                                    }
                                    view.collect_enhancement(&mut model._document.world);
                                    println!(
                                        "nr_cancel_frame={n} pending={}",
                                        view.preparing_enhancement()
                                    );
                                }
                                if mode == "cancel" && (2..=4).contains(&n) {
                                    view.window.request_redraw();
                                    return;
                                }
                                if mode == "close" && n == 4 && view.preparing_enhancement() {
                                    println!("nr_close_pending=1");
                                    self.frames = 4;
                                    el.exit();
                                    return;
                                }
                                if n == 128 || !view.preparing_enhancement() {
                                    println!(
                                        "nr_check_frame={n} samples={} pending={}",
                                        view.samples,
                                        view.preparing_enhancement()
                                    );
                                }
                            }
                            if self.rt_smoke && view.preparing_enhancement() {
                                if std::env::var_os("RAYWEFT_TEST_FRAME_SWITCH").is_some() {
                                    eprintln!("nr_native_us={}", self.start.elapsed().as_micros());
                                    model.camera.rotate(0.25, 0.);
                                    view.window.request_redraw();
                                } else if !view.settled() {
                                    view.window.request_redraw();
                                }
                                return;
                            }
                            self.rt_frames += 1;
                            // 自动验收使用同一个注册服务和逐帧累积路径，仅跳过系统保存对话框。
                            if self.rt_smoke
                                && let Some(path) = std::env::var_os("RAYWEFT_TEST_PHOTO")
                            {
                                if view.shot.is_some() {
                                    return;
                                }
                                let start = if let Some(audit) = view.audit.as_mut() {
                                    // 预热必须积满 128 帧并被实际读回。窗口重绘次数只用于普通冒烟。
                                    if audit.warming() {
                                        view.window.request_redraw();
                                        return;
                                    }
                                    audit.start()
                                } else {
                                    self.rt_frames == 1
                                };
                                let budget = std::env::var("RAYWEFT_TEST_FRAMES")
                                    .ok()
                                    .and_then(|v| v.parse::<u32>().ok())
                                    .unwrap_or(8);
                                if start {
                                    let path = PathBuf::from(&path);
                                    let settings = photography::Settings {
                                        frames: budget,
                                        timed: self.shot_probe.background,
                                        seconds: 2,
                                        exr: !path.is_dir()
                                            && path
                                                .extension()
                                                .is_some_and(|v| v.eq_ignore_ascii_case("exr")),
                                        resolution: std::env::var("RAYWEFT_TEST_SIZE")
                                            .ok()
                                            .and_then(|v| {
                                                let (w, h) = v.split_once('x')?;
                                                Some([w.parse().ok()?, h.parse().ok()?])
                                            })
                                            .or_else(|| {
                                                std::env::var_os("RAYWEFT_TEST_BATCH")
                                                    .map(|_| [513, 289])
                                            }),
                                    };
                                    if std::env::var_os("RAYWEFT_TEST_RAW").is_some() {
                                        return self.fail(
                                            el,
                                            anyhow::anyhow!(
                                                "原始均值请使用 --render --sample-stats"
                                            ),
                                        );
                                    }
                                    if std::env::var_os("RAYWEFT_TEST_ENHANCED").is_some()
                                        && !view.session.latest().is_ok_and(|r| !r.has_hdr())
                                    {
                                        return self
                                            .fail(el, anyhow::anyhow!("没有所要求的增强成片"));
                                    }
                                    if std::env::var_os("RAYWEFT_TEST_SIDE").is_some() {
                                        model.camera = model
                                            .camera
                                            .look_at(
                                                [6.54, 1.53, -1.65].into(),
                                                [1.8, 1.15, -3.05].into(),
                                            )
                                            .unwrap();
                                    }
                                    let test = if std::env::var_os("RAYWEFT_TEST_BATCH").is_some() {
                                        let mut poses = vec![
                                            model.camera,
                                            model.camera.with_focal_mm(50.).unwrap(),
                                        ];
                                        if self.shot_probe.pressure {
                                            poses.push(model.camera.with_focal_mm(35.).unwrap());
                                        }
                                        self.photography.batch(
                                            &view.session,
                                            [size.width, size.height],
                                            settings,
                                            path,
                                            poses
                                                .into_iter()
                                                .map(|pose| {
                                                    FrozenView::current(
                                                        &model._document.world,
                                                        pose,
                                                    )
                                                })
                                                .collect(),
                                        )
                                    } else {
                                        self.photography.start(
                                            &view.session,
                                            FrozenView::current(
                                                &model._document.world,
                                                model.camera,
                                            ),
                                            [size.width, size.height],
                                            settings,
                                            path,
                                        )
                                    };
                                    let physical =
                                        std::env::var_os("RAYWEFT_TEST_PHYSICAL_CLIPS").is_some();
                                    match test.and_then(|job| {
                                        model.activate_shot(job, physical, view.trace.as_deref())
                                    }) {
                                        Ok(active) => {
                                            view.shot = Some(active);
                                            self.shot_probe.started(view, self.rt_frames);
                                            return;
                                        }
                                        Err(e) => return self.fail(el, e),
                                    }
                                }
                                if std::env::var_os("RAYWEFT_TEST_CANCEL").is_some() {
                                    if !self.shot_probe.cancelled
                                        || PathBuf::from(path).exists()
                                        || view.session.paging()
                                        || !view
                                            .session
                                            .latest()
                                            .is_ok_and(|r| r.stamp.task == 0 && !r.stamp.complete)
                                    {
                                        return self
                                            .fail(el, anyhow::anyhow!("取消后残留任务或输出"));
                                    }
                                    println!("photo_cancel_resume=ok");
                                    self.frames = 4;
                                    el.exit();
                                    return;
                                }
                                let batch = std::env::var_os("RAYWEFT_TEST_BATCH").is_some();
                                let path = PathBuf::from(path);
                                if let Some(audit) = view.audit.as_mut() {
                                    use result_audit::Action;
                                    let target = if self.shot_probe.pressure {
                                        path.join("view-003.png")
                                    } else if batch {
                                        path.join("view-002.png")
                                    } else {
                                        path
                                    };
                                    let next = view.session.latest().and_then(|result| {
                                        audit.after_present(result, view.writer.busy(), &target)
                                    });
                                    match next {
                                        Ok(Action::Redraw) => view.window.request_redraw(),
                                        Ok(Action::Rotate) => {
                                            model.camera.rotate(30., 12.);
                                            view.window.request_redraw();
                                        }
                                        Ok(Action::Switch(next)) => self.open(next),
                                        Ok(Action::Wait) => {}
                                        Err(e) => return self.fail(el, e),
                                    }
                                    return;
                                }
                                if view.writer.busy() {
                                    return;
                                }
                                let expected = if batch {
                                    path.join("view-002.png")
                                } else {
                                    path
                                };
                                if !view.session.latest().is_ok_and(|r| {
                                    r.stamp.complete
                                        && if self.shot_probe.background {
                                            self.shot_probe.restored && r.stamp.step > 1
                                        } else {
                                            r.stamp.step == budget
                                        }
                                }) || !expected.is_file()
                                {
                                    return self.fail(el, anyhow::anyhow!("成片验收失败"));
                                }
                                self.frames = 4;
                                el.exit();
                                return;
                            }
                            if self.rt_smoke
                                && self.rt_frames == 1
                                && std::env::var_os("RAYWEFT_TEST_FRAME_SWITCH").is_some()
                            {
                                eprintln!("nr_handoff_us={}", self.start.elapsed().as_micros());
                            }
                            if self.rt_smoke
                                && std::env::var("RAYWEFT_TEST_FRAME_SWITCH").as_deref() == Ok("1")
                                && let Err(err) = view
                                    .smoke_enhancement(&mut model._document.world, self.rt_frames)
                            {
                                return self.fail(el, err);
                            }
                            if self.rt_frames == 1 {
                                // 用真实视口复现“先看模型，再加载 HDR”，而不是带天空重建场景。
                                if self.rt_smoke
                                    && let Some(path) = std::env::var_os("RAYWEFT_TEST_HDR")
                                {
                                    let sky = match Panorama::load(std::path::Path::new(&path)) {
                                        Ok(map) => Lighting::new(map),
                                        Err(e) => return self.fail(el, e),
                                    };
                                    let start = Instant::now();
                                    self.set_lighting(sky);
                                    if self.lighting.is_none() {
                                        return self.fail(el, anyhow::anyhow!("应用测试 HDR 失败"));
                                    }
                                    println!("hdr_apply_us={}", start.elapsed().as_micros());
                                    return;
                                }
                                if !self.stress.is_empty() && model.id == self.generation {
                                    println!(
                                        "switch_rt_us={} generation={}",
                                        self.load_started.elapsed().as_micros(),
                                        model.id
                                    );
                                }
                                println!("rt_present_submitted={:?}", self.start.elapsed());
                            }
                            if view.shot.is_none() && !view.settled() {
                                view.window.request_redraw();
                            }
                            if self.idle_test {
                                if !view.settled() && self.frozen.is_none() && self.frames == 0 {
                                    view.window.request_redraw();
                                    return;
                                }
                                self.frames += 1;
                                if self.frames == 1 || self.frames == 17 {
                                    println!("present={} samples={}", self.rt_frames, view.samples);
                                    let pixels =
                                        match view.capture(&model.camera, &model._document.world) {
                                            Ok(img) => img,
                                            Err(e) => return self.fail(el, e),
                                        };
                                    if let Some(before) = self.frozen.take() {
                                        if pixels != before {
                                            println!(
                                                "diff={}",
                                                pixels
                                                    .pixels()
                                                    .zip(before.pixels())
                                                    .filter(|(a, b)| a != b)
                                                    .count()
                                            );
                                            return self.fail(
                                                el,
                                                anyhow::anyhow!("settled pixels changed"),
                                            );
                                        }
                                        model.camera.rotate(50., 10.);
                                    } else {
                                        self.frozen = Some(pixels);
                                    }
                                }
                                if self.frames == 18 {
                                    if view.samples != 1 {
                                        return self.fail(
                                            el,
                                            anyhow::anyhow!("camera failed to wake renderer"),
                                        );
                                    }
                                    println!("settled=128 identical_redraws=16 resumed=1");
                                    self.frames = 4;
                                    el.exit();
                                    return;
                                }
                                view.window.request_redraw();
                                return;
                            }
                        }
                        if first_preview && !self.tracing && view.trace.is_none() {
                            if self.rt_smoke && !view.enabled {
                                return self.fail(el, anyhow::anyhow!("hardware RT unavailable"));
                            }
                            if !self.smoke || self.rt_smoke {
                                self.build_rt();
                                return;
                            }
                        }
                        if self.smoke && !self.rt_smoke && self.remaining > 0 {
                            return;
                        }

                        if self.smoke
                            && self.frames == 3
                            && let Some(path) = self.smoke_output.take()
                        {
                            let captured = if path
                                .extension()
                                .is_some_and(|s| s.eq_ignore_ascii_case("exr"))
                            {
                                view.session.latest().and_then(|r| r.save_linear(&path))
                            } else {
                                view.capture(&model.camera, &model._document.world)
                                    .and_then(|img| save_png(&path, img))
                            };
                            if let Err(e) = captured {
                                return self.fail(el, e);
                            }
                            println!("captured={}", path.display());
                        }
                        if let Some(panel) = &mut view.panel {
                            #[cfg(windows)]
                            if std::mem::take(&mut panel.photo.start)
                                && panel.photo.ready
                                && view.enabled
                                && view.trace.is_some()
                                && view.shot.is_none()
                            {
                                let settings = panel.photo.settings;
                                let ext = if settings.exr { "exr" } else { "png" };
                                let dialog =
                                    rfd::FileDialog::new().set_parent(view.window.as_ref());
                                let selected = if panel.photo.batch {
                                    dialog.pick_folder()
                                } else {
                                    dialog
                                        .add_filter(ext, &[ext])
                                        .set_file_name(format!("render.{ext}"))
                                        .save_file()
                                };
                                if let Some(path) = selected {
                                    // 新任务冻结点击时的活动相机，不复用上一次封版的机位或尺寸。
                                    let (pose, dims) = (model.camera, [size.width, size.height]);
                                    let task = if panel.photo.batch {
                                        FrozenView::batch(&mut model._document, pose).and_then(
                                            |views| {
                                                self.photography.batch(
                                                    &view.session,
                                                    dims,
                                                    settings,
                                                    path,
                                                    views,
                                                )
                                            },
                                        )
                                    } else {
                                        self.photography.start(
                                            &view.session,
                                            FrozenView::current(&model._document.world, pose),
                                            dims,
                                            settings,
                                            path.with_extension(ext),
                                        )
                                    };
                                    match task.and_then(|job| {
                                        model.activate_shot(
                                            job,
                                            panel.photo.physical_clips,
                                            view.trace.as_deref(),
                                        )
                                    }) {
                                        Ok(active) => {
                                            panel.photo.paused = false;
                                            panel.photo.cancel = false;
                                            panel.photo.open_cuts = 0;
                                            panel.photo.preparing = active.preparing();
                                            panel.photo.sequence = active.job.sequence();
                                            panel.photo.status.clear();
                                            panel.photo.progress = Some(active.job.progress());
                                            view.shot = Some(active);
                                        }
                                        Err(e) => panel.photo.status = format!("无法出图：{e}"),
                                    }
                                }
                                view.window.request_redraw();
                                return;
                            }
                            if let Some(edit) = panel.photo.recall.take() {
                                let document = model.id;
                                if let Err(err) = automation::camera::submit(self, document, edit)
                                    && let Some(p) =
                                        self.view.as_mut().and_then(|v| v.panel.as_mut())
                                {
                                    p.photo.status = format!("切换镜头失败：{err}");
                                    self.windows.refresh("photo");
                                }
                                return;
                            }
                            #[cfg(windows)]
                            if std::mem::take(&mut panel.tools.export_svg) {
                                let document = model.id;
                                self.save_svg_dialog(document);
                                return;
                            }
                            #[cfg(windows)]
                            if std::mem::take(&mut panel.tools.export_hdr)
                                && panel.tools.hdr_ready
                                && view.enabled
                                && view.trace.is_some()
                            {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_parent(view.window.as_ref())
                                    .add_filter("线性 OpenEXR", &["exr"])
                                    .set_file_name("view.exr")
                                    .save_file()
                                {
                                    let path = path.with_extension("exr");
                                    panel.tools.message = Some(
                                        match view.session.latest().and_then(|r| {
                                            view.writer.export(model.id, r, path.clone())
                                        }) {
                                            Ok(()) => format!("正在写入 {}", path.display()),
                                            Err(e) => format!("无法开始写入：{e}"),
                                        },
                                    );
                                    self.windows.refresh("tools");
                                }
                                view.window.request_redraw();
                                return;
                            }
                            if let Some(viewpoint) = panel.tools.direction.take() {
                                self.tools.orient(&mut model.camera, viewpoint);
                                view.window.request_redraw();
                            }
                            if std::mem::take(&mut panel.tools.fullscreen) {
                                fullscreen(&view.window);
                            }
                            if let Some(lighting) = panel.pending.take() {
                                self.set_lighting(lighting);
                                return;
                            }
                            #[cfg(windows)]
                            if std::mem::take(&mut panel.pick) {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_parent(view.window.as_ref())
                                    .add_filter("HDR / EXR", &["hdr", "exr"])
                                    .pick_file()
                                {
                                    self.open(path);
                                }
                                return;
                            }
                        }
                        if self.capture {
                            self.capture = false;
                            let mut path = model.path.with_extension("rayweft.png");
                            if path.exists() {
                                let t = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_millis();
                                path = model.path.with_extension(format!("rayweft-{t}.png"));
                            }
                            let status = match view
                                .capture(&model.camera, &model._document.world)
                                .and_then(|img| save_png(&path, img))
                            {
                                Ok(()) => format!("Saved {}", path.display()),
                                Err(e) => format!("Save failed: {e}"),
                            };
                            view.window
                                .set_title(&format!("{} · {status}", model.title));
                        }
                        if let Some(bench) = &mut self.motion_bench {
                            if self.rt_frames == 0 || self.remaining > 0 {
                                return;
                            }
                            match bench.tick(model, view, &self.trees, &self.gizmos) {
                                Ok(true) => {
                                    self.frames = self.rt_frames;
                                    el.exit();
                                }
                                Ok(false) => {}
                                Err(err) => self.fail(el, err),
                            }
                            return;
                        }
                        if let Some(bench) = &mut self.benchmark {
                            if self.rt_frames == 0 {
                                return;
                            }
                            if self.rt_frames == 1 {
                                println!(
                                    "output={}x{} spp=1 scale={}",
                                    size.width,
                                    size.height,
                                    view.trace.as_ref().unwrap().core.rendering_status().scale
                                );
                            }
                            if bench.tick() {
                                #[cfg(windows)]
                                benchmark::memory();
                                self.frames = self.rt_frames;
                                el.exit();
                                return;
                            }
                            model.camera.rotate(0.8, 0.);
                            return;
                        }
                        if !self.stress.is_empty() {
                            if model.id != self.generation || self.rt_frames == 0 {
                                return;
                            }
                            // 保留原旋转压力测试。固定机位按已提交帧计数，不代表每像素样本数。
                            let target = self.audit_fixed_frames.map_or(4, |n| n.get());
                            if self.rt_frames < target || self.remaining != 0 {
                                if self.audit_fixed_frames.is_none() {
                                    model.camera.rotate(4., 0.);
                                }
                                view.window.request_redraw();
                                return;
                            }
                            if let Some(root) = &self.audit_output {
                                let target = root.join(format!("{:03}.png", self.switches));
                                let result = view
                                    .capture(&model.camera, &model._document.world)
                                    .and_then(|pixels| save_png(&target, pixels));
                                if let Err(err) = result {
                                    return self.fail(el, err);
                                }
                                println!(
                                    "audit_frame={} textures={} rt_frames={} load_ms={} path={:?}",
                                    self.switches,
                                    self.texture_count,
                                    self.rt_frames,
                                    self.load_started.elapsed().as_millis(),
                                    model.path
                                );
                            }
                            println!(
                                "switch={} generation={} triangles_source={:?} elapsed={:?}",
                                self.switches,
                                model.id,
                                model.path.file_name(),
                                self.start.elapsed()
                            );
                            #[cfg(windows)]
                            benchmark::memory();
                            if self.switches
                                == self
                                    .audit_output
                                    .as_ref()
                                    .map_or(50, |_| self.stress.len() - 1)
                            {
                                self.frames = 4;
                                el.exit();
                                return;
                            }
                            self.switches += 1;
                            self.open(self.stress[self.switches % self.stress.len()].clone());
                            return;
                        }
                        if self.smoke && (!self.rt_smoke || self.rt_frames > 0) {
                            self.frames += 1;
                            match self.frames {
                                1 => model.camera.rotate(30., 12.),
                                2 => model.camera.pan(16., 8., size.height as f32),
                                3 => model.camera.zoom(1.),
                                _ => {
                                    println!("camera_frames={}", self.frames);
                                    el.exit();
                                    return;
                                }
                            }
                            view.window.request_redraw();
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
fn run(
    ctx: &Context,
    runtime: &tokio::runtime::Runtime,
    start: Instant,
    materials: MaterialServices,
    #[cfg(windows)] device_provider: Option<Arc<rayweft_render_device_api::DeviceProvider>>,
) -> Result<()> {
    #[cfg(not(windows))]
    let device_provider: Option<Arc<rayweft_render_device_api::DeviceProvider>> = None;
    let importer = ctx.try_service::<Importers>()?;
    let catalog = ctx.try_service::<Catalog>()?;
    let tools = ctx.try_service::<ViewTools>()?;
    let overlays = ctx.try_service::<rayweft_status_overlay::Overlays>()?;
    let outlines = ctx.try_service::<rayweft_outline::Outlines>()?;
    let photography = ctx.try_service::<photography::Photography>()?;
    let mut args = std::env::args_os().skip(1);
    let mut first = args.next();
    if first.as_deref() == Some(std::ffi::OsStr::new("--replay-display")) {
        let source = PathBuf::from(args.next().context("需要带显影条件的线性成片 EXR")?);
        let dest = PathBuf::from(args.next().context("需要新的显示 PNG 路径")?);
        anyhow::ensure!(args.next().is_none(), "回放不接受额外显影参数");
        return render_session::replay_display(&source, &dest);
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--develop")) {
        let mut args = args.peekable();
        let guided = args.next_if(|v| v == "--guides").is_some();
        let source = PathBuf::from(args.next().context("缺少线性 EXR")?);
        let out = PathBuf::from(args.next().context("缺少新输出目录")?);
        let ev = args
            .next()
            .map(|x| x.to_string_lossy().parse::<f32>())
            .transpose()?;
        anyhow::ensure!(args.next().is_none(), "显影参数过多");
        return final_denoise::develop(&source, &out, ev, guided);
    }
    // 只由启动者授权场景与光度目录。MCP 请求不能借助灯具参数打开任意文件。
    let rig = if first.as_deref() == Some(std::ffi::OsStr::new("--panorama")) {
        let path = PathBuf::from(args.next().context("需要 HDR 或 EXR 全景路径")?);
        first = args.next();
        anyhow::ensure!(
            matches!(
                first.as_deref().and_then(|v| v.to_str()),
                Some("--render" | "--mcp")
            ),
            "--panorama 后应接 --render 或 --mcp"
        );
        Some(Arc::new(rayweft_view::light_rig::Rig::panorama(&path)?))
    } else if first.as_deref() == Some(std::ffi::OsStr::new("--light-rig")) {
        let path = PathBuf::from(args.next().context("需要灯组 JSON")?);
        let dir = PathBuf::from(args.next().context("需要配光根目录")?);
        let rig = rayweft_view::light_rig::Rig::open(&path, &dir)?;
        first = args.next();
        let rig = if first.as_deref() == Some(std::ffi::OsStr::new("--rtxdi-sky")) {
            first = args.next();
            rig.with_sample_sky()?
        } else {
            rig
        };
        eprintln!(
            "rig_lights={} ies_lights={} rtxdi_sky={}",
            rig.count(),
            rig.profiled,
            rig.has_sample_sky()
        );
        Some(Arc::new(rig))
    } else {
        None
    };
    if first.as_deref() == Some(std::ffi::OsStr::new("--texture-plugins")) {
        if let Some(op) = args.next() {
            let key = args.next().context("需要扩展 ID")?;
            anyhow::ensure!(args.next().is_none(), "多余参数");
            let on = match op.to_str() {
                Some("enable") => true,
                Some("disable") => false,
                _ => anyhow::bail!("使用 enable 或 disable"),
            };
            importer
                .textures
                .set_enabled(key.to_str().context("无效扩展 ID")?, on)?;
        }
        if let Some(error) = importer.textures.error() {
            anyhow::bail!("插件配置错误：{error}");
        }
        println!("{}", importer.textures.list());
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--render")) {
        return headless::once(importer, device_provider, args, rig);
    }
    if let Some(
        mode @ ("--save-model" | "--inspect-model" | "--export-section" | "--save-section"),
    ) = first.as_deref().and_then(|s| s.to_str())
    {
        return model_io::cli(&importer, mode, args);
    }
    let stdio = first.as_deref() == Some(std::ffi::OsStr::new("--mcp"));
    if stdio {
        first = args.next();
        if first.as_deref() == Some(std::ffi::OsStr::new("--headless")) {
            let input = args
                .next()
                .context("--mcp --headless <模型> <输出根目录>")?;
            let root = args.next().context("需要输出根目录")?;
            anyhow::ensure!(args.next().is_none(), "多余参数");
            return runtime.block_on(headless::serve(
                ctx,
                importer,
                input.into(),
                root.into(),
                device_provider,
                rig,
            ));
        }
    }

    let bench = first.as_deref() == Some(std::ffi::OsStr::new("--bench-rt"));
    let motion_bench = first.as_deref() == Some(std::ffi::OsStr::new("--bench-selection"));
    let audit_fixed_frames = if first.as_deref() == Some(std::ffi::OsStr::new("--audit-fixed-rt")) {
        let count = args
            .next()
            .context("--audit-fixed-rt <正帧数> <新目录> <模型...>")?;
        Some(
            count
                .to_string_lossy()
                .parse::<std::num::NonZeroU32>()
                .context("帧数必须为正整数")?,
        )
    } else {
        None
    };
    let audit_output = if audit_fixed_frames.is_some()
        || first.as_deref() == Some(std::ffi::OsStr::new("--audit-rt"))
    {
        let dir = PathBuf::from(args.next().context("--audit-rt <新目录> <模型...>")?);
        Some(dir)
    } else {
        None
    };
    let stress =
        audit_output.is_some() || first.as_deref() == Some(std::ffi::OsStr::new("--stress-rt"));
    let idle_test = first.as_deref() == Some(std::ffi::OsStr::new("--smoke-idle"));
    let measure_open = first.as_deref() == Some(std::ffi::OsStr::new("--measure-open"));
    let rt_smoke = measure_open
        || idle_test
        || stress
        || bench
        || motion_bench
        || first.as_deref() == Some(std::ffi::OsStr::new("--smoke-rt"));
    let export_preview = first.as_deref() == Some(std::ffi::OsStr::new("--export-preview"));
    let smoke = rt_smoke || first.as_deref() == Some(std::ffi::OsStr::new("--smoke"));
    if export_preview {
        let path = PathBuf::from(args.next().context("expected model input")?);
        let output = PathBuf::from(args.next().context("expected new PNG path")?);
        return export::export(
            &importer,
            &path,
            &output,
            export::PreviewOptions::parse(args)?,
            start,
            device_provider.as_ref().map(|p| p.open),
        );
    }
    let file = if smoke {
        Some(args.next().context("--smoke requires a model path")?)
    } else {
        first
    };
    let mut models = Vec::new();
    if stress {
        models.push(PathBuf::from(file.as_ref().context("missing model")?));
        models.extend(args.by_ref().map(PathBuf::from));
        anyhow::ensure!(
            audit_output.is_some() || models.len() >= 2,
            "--stress-rt requires two or more model paths"
        );
        if let Some(dir) = &audit_output {
            std::fs::create_dir(dir)?;
        }
    }
    let events = EventLoop::<Message>::with_user_event().build()?;
    // 这两张积分表与场景和设备无关。与驱动初始化并行，避免首次 upload 才串行计算。
    // 复用 ThreeRT 原有 OnceLock，未能创建线程时仍由建场惰性求值，精度和结果不变。
    if std::env::var_os("RAYWEFT_LAZY_LUT").is_none() {
        let _ = std::thread::Builder::new()
            .name("rayweft-energy".into())
            .spawn(move || {
                let begin = Instant::now();
                let _ = threert_render::glass_energy_lut();
                let glass = begin.elapsed();
                drop(threert_render::energy_lut());
                if std::env::var_os("THREERT_GPU_TIMING").is_some() {
                    println!(
                        "gpu_timing glass_lut_us={} specular_lut_us={}",
                        glass.as_micros(),
                        (begin.elapsed() - glass).as_micros()
                    );
                }
            });
    }
    // GPU 初始化只依赖事件投递端，不必串行等待命令和材质消费者注册。
    let status = ctx.try_service::<status::Status>()?;
    let device_task = status.begin("初始化光追设备");
    let proxy = events.create_proxy();
    std::thread::spawn(move || {
        // GPU 就绪即启动预览；光追模块可在同一设备后台编译。
        let init = || {
            use rayweft_view::device::{self, Workload};
            let work = if smoke && !rt_smoke {
                Workload::Raster
            } else {
                Workload::Trace
            };
            device::open(work, device_provider.as_ref().map(|p| p.open), |gpu| {
                println!(
                    "pipeline_cache_supported={} device_ready={:?}",
                    gpu.device
                        .features()
                        .contains(wgpu::Features::PIPELINE_CACHE),
                    start.elapsed()
                );
                let _ = proxy.send_event(Message::Device(viewport::Graphics {
                    instance: gpu.instance.clone(),
                    provider: device_provider.clone(),
                    adapter: gpu.adapter.clone(),
                    pipelines: device::pipelines(gpu),
                    startup: gpu.pipeline_batch(),
                    queue: gpu.queue.clone(),
                    hwrt: gpu.hwrt,
                }));
                if work == Workload::Trace {
                    device_task.stage("准备场景无关管线集 · 可继续操作预览");
                }
            })
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(init))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("GPU initialization failed")));
        drop(device_task);
        println!("engine_ready={:?}", start.elapsed());
        let _ = proxy.send_event(Message::Engine(Box::new(result)));
    });
    let providers = runtime.block_on(automation::install(
        ctx,
        events.create_proxy(),
        stdio,
        &materials,
    ))?;
    if let Some(b) = &materials.bridge {
        let proxy = events.create_proxy();
        b.bind(Box::new(move |id, cmd| {
            proxy
                .send_event(Message::Material(id, cmd))
                .map_err(|_| anyhow::anyhow!("窗口已关闭"))
        }));
    }
    let mut app = App {
        picking: ctx.try_service()?,
        trees: ctx.try_service()?,
        outliner: Default::default(),
        windows: panel_host::Host::new(ctx.try_service()?),
        photometry: ctx.try_service()?,
        modifiers: ctx.try_service()?,
        gizmos: ctx.try_service::<gizmos::Gizmos>()?,
        transforms: ctx.try_service::<rayweft_view::transforms::Transforms>()?,
        status,
        start,
        proxy: events.create_proxy(),
        importer,
        catalog,
        tools,
        overlays,
        outlines,
        svg_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        photography,
        materials,
        window: None,
        view: None,
        pending: None,
        active: None,
        generation: 0,
        load_started: start,
        import_task: None,
        texture_task: None,
        progress_tick: start,
        latest: Arc::default(),
        textures: vec![],
        remaining: 0,
        texture_count: 0,
        texture_logged: false,
        sky_id: 0,
        lighting: None,
        rig,
        loading: false,
        imports: Default::default(),
        section: Default::default(),
        stress: models,
        audit_output,
        audit_fixed_frames,
        switches: 0,
        pointer: Pointer::default(),
        first: false,
        smoke,

        rt_smoke,
        idle_test,
        measure_open,
        motion_pending: false,
        frozen: None,
        benchmark: bench.then(benchmark::OrbitRun::default),
        motion_bench: motion_bench.then(benchmark::selection::MotionRun::default),
        input: input::Input::new(ctx.try_service()?),
        navigation: Default::default(),
        clock: Default::default(),
        capture: false,
        smoke_output: if smoke {
            args.next().map(PathBuf::from)
        } else {
            None
        },
        tracing: false,
        parked: None,
        rt_frames: 0,
        prepare_test_frames: 0,
        shot_probe: result_audit::ShotProbe::new(rt_smoke),
        frames: 0,
        error: None,
    };
    if let Some(path) = file {
        app.open(path.into());
    }
    if !smoke && let Some(hdr) = args.next().map(PathBuf::from) {
        anyhow::ensure!(Panorama::accepts(&hdr), "expected HDR or EXR");
        app.open(hdr);
    }
    // 事件循环使用 Wait；热装卸时唤醒一次，不靠鼠标移动或空转同步配置。
    let mut changes = app.input.notifications();
    let proxy = events.create_proxy();
    let input_watch = runtime.spawn(async move {
        while changes.changed().await.is_ok() {
            if proxy
                .send_event(Message::Execute(Box::new(App::refresh_inputs)))
                .is_err()
            {
                break;
            }
        }
    });
    let result = events.run_app(&mut app);
    input_watch.abort();
    for handle in providers.into_iter().rev() {
        runtime.block_on(handle.dispose())?;
    }
    result?;
    if smoke {
        println!("event_loop_exit={:?}", start.elapsed());
    }
    if let Some(view) = app.view.take() {
        view.shutdown(start, smoke);
    }
    if smoke {
        println!("renderer_dropped={:?}", start.elapsed());
    }
    if let Some(e) = app.error {
        return Err(e);
    }
    anyhow::ensure!(!smoke || app.frames >= 4, "smoke test interrupted");
    Ok(())
}
// OLE 文件拖放期间 winit 可能不发 CursorMoved；使用当前物理屏幕点减去客户区原点。
fn drop_position(
    window: &winit::window::Window,
    last: Option<PhysicalPosition<f64>>,
) -> Option<(f32, f32)> {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetCursorPos(point: *mut [i32; 2]) -> i32;
        }
        let mut p = [0; 2];
        if unsafe { GetCursorPos(&mut p) } != 0
            && let Ok(o) = window.inner_position()
        {
            return Some(((p[0] - o.x) as f32, (p[1] - o.y) as f32));
        }
    }
    last.map(|p| (p.x as f32, p.y as f32))
}
#[cfg(windows)]
fn material_file(
    model: &mut ActiveModel,
    cmd: MaterialEdit,
    window: &Window,
    proxy: EventLoopProxy<Message>,
    catalog: Arc<rayweft_view::texture_plugins::Catalog>,
) -> Result<()> {
    use rayweft_view::archive;
    let id = model.id;
    let dialog = rfd::FileDialog::new().set_parent(window);
    let (label, extension) = match cmd {
        MaterialEdit::SaveModel => ("OpenUSD 二进制模型", "usdc"),
        MaterialEdit::ExportText => ("OpenUSD 文本场景", "usda"),
        MaterialEdit::ExportBundle => ("OpenUSD 单文件交付", "usdz"),
        MaterialEdit::SaveMaterial(_) => ("MaterialX OpenPBR", "mtlx"),
        _ => ("", ""),
    };
    let save = !extension.is_empty();
    let path = if save {
        let stem = model.path.file_stem().unwrap_or_default().to_string_lossy();
        dialog
            .add_filter(label, &[extension])
            .set_file_name(format!(
                "{stem}-{}.{extension}",
                if extension == "mtlx" {
                    "材质"
                } else {
                    "导出"
                }
            ))
            .save_file()
    } else if matches!(cmd, MaterialEdit::PickMap(..)) {
        dialog.add_filter("贴图", &catalog.suffixes()).pick_file()
    } else {
        dialog.add_filter("MaterialX", &["mtlx"]).pick_file()
    };
    let Some(mut path) = path else { return Ok(()) };
    if save && path.extension().is_none() {
        path.set_extension(extension);
    }
    if save {
        let only = if let MaterialEdit::SaveMaterial(i) = cmd {
            Some(i)
        } else {
            None
        };
        let export = model.export_snapshot(only, window)?;
        window.set_title("正在导出开放标准资产…");
        rayon::spawn(move || {
            let result = export.save(&path);
            let _ = proxy.send_event(match result {
                Ok(()) => Message::Saved(id, format!("已保存 {}", path.display())),
                Err(e) => Message::DropError(id, format!("保存失败：{e:#}")),
            });
        });
    } else {
        rayon::spawn(move || {
            let result = (|| -> Result<MaterialEdit> {
                let textures = catalog.snapshot()?;
                match cmd {
                    MaterialEdit::LoadMaterial(i) => Ok(MaterialEdit::Replace(
                        i,
                        Box::new(archive::load_material_with(&path, &textures)?),
                    )),
                    MaterialEdit::PickMap(i, k) => Ok(MaterialEdit::Map(
                        i,
                        k,
                        textures.load(&path)?.pixels().clone(),
                    )),
                    _ => anyhow::bail!("未知材质命令"),
                }
            })();
            let _ = proxy.send_event(match result {
                Ok(c) => Message::Material(id, c),
                Err(e) => Message::DropError(id, format!("载入失败：{e:#}")),
            });
        });
    }
    Ok(())
}
fn main() -> Result<(), BoxError> {
    let start = Instant::now();
    // 部分 Windows NVIDIA 驱动在屏蔽所有 CUDA 设备后于 vkCreateDevice 内访问冲突。
    // 不改写调用者的设备隔离。仅在命中该环境且首选 Vulkan 设备是 NVIDIA 时提前报错。
    #[cfg(windows)]
    if std::env::var("CUDA_VISIBLE_DEVICES").is_ok_and(|v| v.trim() == "-1") {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        if let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            }))
            && adapter.get_info().vendor == 0x10de
        {
            return Err("CUDA_VISIBLE_DEVICES=-1 已显式屏蔽 NVIDIA 设备。当前驱动在此配置下创建 Vulkan 设备会崩溃，请从未设置该变量的环境启动光纬。".into());
        }
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--measure-open")
    {
        println!(
            "epoch_us={}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_micros()
        );
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let ctx = Context::new();
    let _transforms = runtime.block_on(ctx.spawn(PreparedPlugin::from_input(
        rayweft_view::transforms::TransformPlugin,
        (),
    )))?;
    #[cfg(windows)]
    let shm = if std::env::var_os("RAYWEFT_NO_SHM").is_none() {
        Some(
            runtime
                .block_on(ctx.spawn(PreparedPlugin::from_input(cordis_shm::SharedMemory, ())))?,
        )
    } else {
        None
    };
    let material = if std::env::var_os("RAYWEFT_NO_MATERIALS").is_none() {
        Some(runtime.block_on(ctx.spawn(PreparedPlugin::from_input(MaterialPlugin, ())))?)
    } else {
        None
    };
    let api = material
        .as_ref()
        .map(|_| ctx.try_service::<Materials>())
        .transpose()?;
    let panel_plugin = if let Some(api) = api
        .clone()
        .filter(|_| std::env::var_os("RAYWEFT_NO_MATERIAL_PANEL").is_none())
    {
        Some(runtime.block_on(ctx.spawn(PreparedPlugin::from_input(PanelPlugin, api)))?)
    } else {
        None
    };
    let drop_plugin =
        if let Some(api) = api.filter(|_| std::env::var_os("RAYWEFT_NO_ALBEDO_DROP").is_none()) {
            Some(runtime.block_on(ctx.spawn(PreparedPlugin::from_input(DropPlugin, api)))?)
        } else {
            None
        };
    let status_plugin =
        runtime.block_on(ctx.spawn(PreparedPlugin::from_input(status::StatusPlugin, ())))?;
    let views = runtime.block_on(ctx.spawn(PreparedPlugin::from_input(ViewToolsPlugin, ())))?;
    let overlays = runtime.block_on(ctx.spawn(PreparedPlugin::from_input(
        rayweft_status_overlay::StatusOverlayPlugin,
        (),
    )))?;
    let outlines = runtime.block_on(ctx.spawn(PreparedPlugin::from_input(
        rayweft_outline::OutlinePlugin,
        (),
    )))?;
    let photos = runtime.block_on(ctx.spawn(PreparedPlugin::from_input(
        photography::PhotographyPlugin,
        (),
    )))?;
    let plugin = runtime.block_on(ctx.spawn(PreparedPlugin::from_input(ImportPlugin, ())))?;
    // 实验后端按需安装。没有选装时不请求额外 Vulkan 能力。
    #[cfg(windows)]
    let nr = if std::env::var("RAYWEFT_OPEN_NR").as_deref() == Ok("1")
        || (rayweft_open_dlss_nr::runtime_dir().is_some()
            && std::env::var("RAYWEFT_OPEN_NR").as_deref() != Ok("0"))
    {
        Some(runtime.block_on(ctx.spawn(PreparedPlugin::from_input(
            rayweft_open_dlss_nr::OpenNrPlugin,
            (),
        )))?)
    } else {
        None
    };
    let catalog = runtime.block_on(ctx.spawn(PreparedPlugin::from_input(CatalogPlugin, ())));
    let result = match catalog {
        Ok(handle) => {
            let run_result = (|| -> Result<()> {
                run(
                    &ctx,
                    &runtime,
                    start,
                    MaterialServices {
                        bridge: material
                            .as_ref()
                            .map(|_| ctx.try_service::<Bridge>())
                            .transpose()?,
                        panel: panel_plugin
                            .as_ref()
                            .map(|_| ctx.try_service::<PanelClient>())
                            .transpose()?,
                        dropper: drop_plugin
                            .as_ref()
                            .map(|_| ctx.try_service::<ImageDrop>())
                            .transpose()?,
                    },
                    #[cfg(windows)]
                    nr.as_ref()
                        .map(|_| ctx.try_service::<rayweft_render_device_api::DeviceProvider>())
                        .transpose()?,
                )
            })();
            let cleanup = runtime.block_on(handle.dispose());
            run_result.and(cleanup.map_err(Into::into))
        }
        Err(e) => Err(e.into()),
    };
    #[cfg(windows)]
    if let Some(handle) = nr {
        runtime.block_on(handle.dispose())?;
    }
    runtime.block_on(plugin.dispose())?;
    runtime.block_on(photos.dispose())?;
    runtime.block_on(outlines.dispose())?;
    runtime.block_on(overlays.dispose())?;
    runtime.block_on(views.dispose())?;
    runtime.block_on(status_plugin.dispose())?;
    if let Some(h) = drop_plugin {
        runtime.block_on(h.dispose())?;
    }
    if let Some(h) = panel_plugin {
        runtime.block_on(h.dispose())?;
    }
    if let Some(handle) = material {
        runtime.block_on(handle.dispose())?;
    }
    #[cfg(windows)]
    if let Some(handle) = shm {
        runtime.block_on(handle.dispose())?;
    }
    // Windows 的标准输入阻塞读取不能被 Tokio 强制中止，关闭窗口不等客户端送 EOF。
    runtime.shutdown_timeout(std::time::Duration::from_millis(300));
    result.map_err(Into::into)
}
