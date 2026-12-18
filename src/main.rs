// stdio 会话独占 stdout，普通启动保留基准脚本依赖的输出。
macro_rules! println { ($($t:tt)*)=>{rayweft_view::diagnostic!($($t)*)} }
mod model_queue;
mod placement;
mod automation;
mod benchmark;
mod final_denoise;
mod headless;
mod photo_tiles;
mod photography;
mod sample_film;
mod status;
mod tiled_exr;
use rayweft_view::view_tools::{ViewTools, ViewToolsPlugin};
fn fullscreen(window: &Window) {
    let next = window
        .fullscreen()
        .is_none()
        .then_some(winit::window::Fullscreen::Borderless(None));
    window.set_fullscreen(next);
}
mod browser;
mod ies_drop;
mod export;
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
mod panel;
mod outliner;
mod tool_window;
mod panel_host;
mod window_group;
use window_group::InstanceTitle;
use rayweft_view::gizmos;
mod transform_panel;
use rayweft_view::environment::{Lighting, Panorama};
use rayweft_view::materials::{Bridge, MaterialPlugin};
mod present;
mod viewport;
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
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::Key,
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
    Disconnect,
    Material(u64, MaterialEdit),
    DropError(u64, String),
    Saved(u64, String),
    ImportStage(u64, &'static str),
    ImportBounds(u64, glam::Vec3),
    Texture(u64, usize, rayweft_view::preview::Albedo),
    Browser(Result<browser::Reply>),
    Sky(u64, Result<Panorama>),
    Traced(u64, Result<Box<Trace>>),
    Device(viewport::Graphics),
    Engine(Box<Result<Gpu>>),
    Loaded(u64, Box<Result<Loaded>>),
}
struct ActiveModel {
    id: u64,
    render:u64,
    files:usize,
    triangles:u64,
    path: PathBuf,
    title: String,
    _document: Document,
    native: Option<rayweft_view::native::Snapshot>,
    camera: Orbit,
    min: glam::Vec3,
    max: glam::Vec3,
}
impl ActiveModel {
    fn sample_material(
        &mut self,
        p: PhysicalPosition<f64>,
        size: winit::dpi::PhysicalSize<u32>,
    ) -> Option<usize> {
        let width = size.width.max(1) as f32;
        let height = size.height.max(1) as f32;
        let point = self
            .camera
            .matrix(width / height)
            .inverse()
            .project_point3(glam::Vec3::new(
                2. * p.x as f32 / width - 1.,
                1. - 2. * p.y as f32 / height,
                0.,
            ));
        let origin = self.camera.eye();
        rayweft_view::materials::pick(
            &mut self._document.world,
            origin,
            (point - origin).normalize(),
        )
    }
}
#[derive(Default)]
struct Pointer {
    click:Option<PhysicalPosition<f64>>,
    last: Option<PhysicalPosition<f64>>,
    rotate: bool,
    pan: bool,
}
impl App{fn sync_tree(&mut self){let Some(v)=self.view.as_mut()else{return};let o=&mut self.outliner;if v.panel.as_mut().is_some_and(|p|std::mem::take(&mut p.tree_request)){o.open=!o.open;}
let stamp=self.active.as_ref().map(|m|(m.id,self.trees.revision(&m._document.world)));
if o.stamp!=stamp{
    if o.stamp.map(|s|s.0)!=stamp.map(|s|s.0){o.model=Default::default();}
    o.model.invalidate();o.stamp=stamp;
    // 重挂可能把当前节点移入折叠的组合。只在结构变化后重新展开路径。
    if let Some(m)=&mut self.active{
        let w=&mut m._document.world;
        if let Some(id)=self.trees.selected(w){o.model.reveal(self.trees.get(w),id);}else{o.model.selected=None;}
        if let Some(p)=&mut v.panel{p.transform.refresh=p.transform.open;}
    }
self.windows.refresh("tree");
}}
fn select_node(&mut self,id:bevy_ecs::entity::Entity)->anyhow::Result<bool>{
let (Some(v),Some(m))=(&mut self.view,&mut self.active)else{return Ok(false)};let w=&mut m._document.world;anyhow::ensure!(!w.contains_resource::<gizmos::Gesture>(),"请先结束拖动");
self.trees.select(w,id)?;let tree=self.trees.get(w);let o=&mut self.outliner;if o.stamp!=Some((m.id,tree.revision)){o.model.invalidate();o.stamp=Some((m.id,tree.revision));}o.model.reveal(tree,id);self.windows.refresh("tree");
let row=self.transforms.transform_row(w,id);let editable=row.is_some();if let Some(p)=&mut v.panel{p.transform.focus_entity(row);self.windows.refresh("properties");v.window.request_redraw();}Ok(editable)}
fn pick_node(&mut self,document:u64,pixel:[f32;2],select:bool)->anyhow::Result<Option<(rayweft_view::picking::Hit,bool)>>{let m=self.active.as_mut().ok_or_else(||anyhow::anyhow!("等待场景"))?;anyhow::ensure!(m.id==document&&!self.loading,"文档已切换");let v=self.view.as_ref().ok_or_else(||anyhow::anyhow!("等待视口"))?;let s=v.window.inner_size();let w=&mut m._document.world;let Some(hit)=self.picking.pixel(w,m.camera,[s.width,s.height],pixel)?else{return Ok(None)};let editable=if select{self.select_node(hit.entity)?}else{self.transforms.transform_row(w,hit.entity).is_some()};Ok(Some((hit,editable)))}}
struct App {
    picking:Arc<rayweft_view::picking::Picking>,
    trees:Arc<rayweft_view::hierarchy::Trees>,outliner:outliner::Outliner,
windows:panel_host::Host,
    modifiers:Arc<rayweft_view::transforms::modifiers::Modifiers>,
    gizmos: Arc<gizmos::Gizmos>,
photometry:Arc<rayweft_view::light_rig::PhotometricLights>,
    transforms: Arc<rayweft_view::transforms::Transforms>,
    status: Arc<status::Status>,
    start: Instant,
    proxy: EventLoopProxy<Message>,
    importer: Arc<Importers>,
    catalog: Arc<Catalog>,
    tools: Arc<ViewTools>,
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
    imports:model_queue::Queue,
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
    ctrl: bool,
    shift: bool,
    capture: bool,
    smoke_output: Option<PathBuf>,
    tracing: bool,
    parked: Option<Box<Trace>>,
    rt_frames: u32,
    prepare_test_frames: u32,
    frames: u32,
    error: Option<anyhow::Error>,
}
impl App {
    fn request(&mut self, request: browser::Request) {
        use browser::{Reply, Request};
        if matches!(request, Request::Apply(..)) {
            self.sky_id += 1;
        }
        let sky_id = self.sky_id;
        let work =
            matches!(request, Request::Apply(..)).then(|| self.status.begin("获取 HDR 天球"));
        let provider = self.catalog.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let _work = work;
            let r = match request {
                Request::List(refresh) => provider.list(refresh).map(Reply::List),
                Request::Thumb(entry) => provider
                    .thumbnail(&entry)
                    .map(|img| Reply::Thumb(entry.id, img)),
                Request::Apply(id, res) => provider.load(&id, &res).map(|map| {
                    let _ = proxy.send_event(Message::Sky(sky_id, Ok(map)));
                    Reply::Applied
                }),
            };
            let _ = proxy.send_event(Message::Browser(r));
        });
    }
    fn set_lighting(&mut self, next: Lighting) {
        if let Some(view) = &mut self.view
            && let Some(trace) = &mut view.trace
        {
            let changed = trace.environment(&next);
            if let Err(e) = changed {
                if let Some(previous) = &self.lighting {
                    let _ = trace.environment(previous);
                }
                view.window.set_instance_title(&format!("Rayweft View · HDR: {e}"));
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
                "Rayweft View · {} · {:.0}° · {:+.1} EV · Sun {:.1}",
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
        self.enqueue(path,true);
    }
    fn start_import(&mut self,path:PathBuf){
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
        let append=self.imports.append;
        let placement = self.imports.preview.is_some();
        let proxy = self.proxy.clone();
        let importer = self.importer.clone();
        let latest = self.latest.clone();
        if let Some(window) = &self.window {
            window.set_instance_title("Rayweft View · Loading…");
        }
        std::thread::spawn(move || {
            let load = || -> Result<Loaded> {
                let bounds = |size| {let _=proxy.send_event(Message::ImportBounds(generation,size));};
                let mut document = importer.open_progressive(&path, &|label| {
                    let _ = proxy.send_event(Message::ImportStage(generation, label));
                }, placement.then_some(&bounds))?;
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
                    native: if append {None}else{document.native_snapshot()},
                    path,
                    document,
                    raster,
                })
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(load))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("invalid model: decoder failed")));
            // 导入阶段已解析全部纹理。这里仅移交底色上传句柄，文档继续持有其资源。
            let images = result.as_ref().ok().map(|model| model.document.images.clone());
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
                    || proxy.send_event(Message::Texture(generation, key, img)).is_err()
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
            // 第一次分派可能触发驱动编译，让窗口继续响应预览操作。
            let warm = || -> Result<Box<Trace>> {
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
                work.stage("渲染光追首帧");
                trace.core.render(1, |_, _| {});
                let warmed = started.elapsed();
                println!("rt_phase=warmed generation={id}");
                work.stage("保存管线缓存");
                drop(batch);
                println!(
                    "rt_build={constructed:?} warm={:?} persist={:?}",
                    warmed - constructed,
                    started.elapsed() - warmed
                );
                Ok(trace)
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(warm))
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
            && !p.can_commit(self.imports.ready_at.map(|t| t.elapsed()).unwrap_or_default())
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
        if self.imports.append && self.pending.is_some() {automation::stop_animation(self)?;}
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
                self.active.as_ref().is_some_and(|m| m.id == p.anchor.document),
                "放置目标场景已切换"
            );
            p.anchor.place(&mut document, &mut raster)?;
        }
        let mut mesh=view.prepare_mesh(&raster)?;
        let append=self.imports.append;
        if append {
            let m=self.active.as_mut().context("追加需要已有文档")?;
            let ids=m._document.append(document)?;
            mesh.rekey(&ids);
            m.native=m._document.native_snapshot();
            m.render=self.generation;
            m.files+=1;
            m.triangles+=raster.triangles;
            m.min=m.min.min(raster.min);
            m.max=m.max.max(raster.max);
            m.title=format!("{} · {} 个模型 · {} triangles — Rayweft View",m.path.file_name().unwrap_or_default().to_string_lossy(),m.files,m.triangles);
        } else {
        let size = view.window.inner_size();
        let (min, max) = (raster.min, raster.max);
        let camera = Orbit::fit(
            min,
            max,
            size.width.max(1) as f32 / size.height.max(1) as f32,
        );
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
self.transforms.attach_camera(&mut document.world,camera);
        self.active = Some(ActiveModel {
            render:self.generation, files:1, triangles:raster.triangles,
            id: self.generation,
            path: path.clone(),
            title,
            _document: document,
            native,
            camera,
            min,
            max,
        });
            self.imports.remembered=false;
        }
        view.install_mesh(mesh,append);
        for (key,img) in self.textures.drain(..){view.texture(key,&img)?;}
        self.first=true;
        self.rt_frames=0;
        view.cancel_shot("模型已切换");
        if let Some(old) = view.trace.take().or_else(||view.detached.take()) {self.parked=Some(old);}
        view.invalidate();
        if let Some(m)=self.active.as_ref(){view.window.set_instance_title(&format!("{} · Preview",m.title));}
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
self.sync_tree();self.sync_windows(el);
        // 不让等待驱动的阶段停在一张静态预览，也不在就绪后持续轮询。
        let busy = self.status.busy();
        if busy && let Some(view) = &self.view {
            let now = Instant::now();
            if now >= self.progress_tick {
                view.window.request_redraw();
                self.progress_tick = now + std::time::Duration::from_millis(100);
            }
            el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                self.progress_tick,
            ));
        } else {
            el.set_control_flow(winit::event_loop::ControlFlow::Wait);
        }
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        match el.create_window(
            window_group::attributes("Rayweft View · Drop a model or press Ctrl+O")
                .with_active(!self.smoke)
                .with_inner_size(if self.benchmark.is_some() {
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
if matches!(&event,Message::Saved(..)|Message::DropError(..)|Message::Material(..)|Message::Traced(..)){self.windows.refresh("material");}
        match event {
            Message::Execute(work) => {
                work(self);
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
                if let (Some(b), Some(view), Some(model)) =
                    (&self.materials.bridge, &mut self.view, &mut self.active)
                    && model.id == id
                    && let Some(trace) = &mut view.trace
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
                        if let Err(e) =
                            material_file(model, b, cmd, &view.window, self.proxy.clone(), self.importer.textures.clone())
                        {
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
                    let err = b
                        .execute(id, &mut model._document.world, trace, cmd)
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
            Message::Browser(r) => {
                if let Some(view) = &mut self.view
                    && let Some(panel) = &mut view.panel
                {
                    panel.browser.reply(self.windows.context("browser"),r);self.windows.refresh("browser");
                    view.window.request_redraw();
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
                            .and_then(|_| trace.attach_camera(&mut model._document.world, model.camera))
                            .and_then(|_|trace.attach_photometry(&mut model._document.world).map(drop))
                        {
                            self.model_error(el, e);
                            return;
                        }
                        if let Some(b) = &self.materials.bridge
                            && let Err(e) = b.start(model.id, &mut model._document.world, &mut trace)
                        {
                            self.model_error(el, e);
                            return;
                        }
if let Err(e)=view.attach_scene(trace,&model._document.world,model.native.is_some()){self.model_error(el,e);return;}
if view.raster_only(){view.window.set_instance_title("光栅预览 · 单体模型未绑定节点，光追出图已停用");view.invalidate();return;}
                        if let Some(panel)=&mut view.panel {
                            panel.transform.refresh=panel.transform.open;
                        }
                        view.invalidate();
                        if let Some(lighting) = self.lighting.clone() {
                            self.set_lighting(lighting);
                            return;
                        }
                        if view.enabled {
                            view.window.set_instance_title(&format!("{} · RT", model.title));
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
                let view = self
                    .window
                    .clone()
                    .context("window missing")
                    .and_then(|w| Viewport::new(w, gpu));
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
                if id != self.generation || self.remaining==0 {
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
                if id == self.generation && self.loading && let Some(p) = &mut self.imports.preview {
                    p.dimensions(size, false);
                    if let Some(v) = &self.view {
                        v.window.request_redraw();
                    }
                }
                return;
            }
            Message::ImportStage(id, label) => {
                if id == self.generation && self.loading {
                    if let Some(task) = &self.import_task {
                        task.stage(label);
                    }
                }
            }
            Message::Loaded(id, result) => {
                if id != self.generation {return;}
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
                        self.loading=false; self.imports.preview=None;
                        if let Some(panel)=self.view.as_mut().and_then(|v|v.panel.as_mut()){panel.placement=None;}
                        self.imports.failed=Some(format!("{e:#}"));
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
        if self.window.as_ref().is_none_or(|main|main.id()!=id){if let Err(e)=self.tool_event(id,event){eprintln!("工具窗: {e}");}return;}
        if self.placement_event(&event) {return;}
        if let Some(view) = &mut self.view
            && let Some(panel) = &mut view.panel
            && panel.event(&view.window, &event)
            && matches!(
                event,
                WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::CursorMoved { .. }
                    | WindowEvent::KeyboardInput { .. }
            )
        {
            self.pointer = Pointer::default();
            return;
        }
        match event {
            WindowEvent::KeyboardInput { ref event, .. }
                if event.state.is_pressed()
                    && !event.repeat
                    && matches!(event.logical_key,Key::Character(ref s) if s.eq_ignore_ascii_case("h")) =>
            {
                if let Some(view) = &mut self.view {
                    view.toggle_panel(false);
                }
                return;
            }
            WindowEvent::KeyboardInput { ref event, .. }
                if event.state.is_pressed()
                    && !event.repeat
                    && event.logical_key == Key::Named(winit::keyboard::NamedKey::F11) =>
            {
                if let Some(window) = &self.window {
                    fullscreen(window);
                }
                return;
            }
            WindowEvent::CloseRequested => {
                el.exit();
                return;
            }
            #[cfg(windows)]
            WindowEvent::KeyboardInput { event, .. }
                if self.ctrl
                    && event.state.is_pressed()
                    && !event.repeat
                    && matches!(event.logical_key,Key::Character(ref s) if s.eq_ignore_ascii_case("o")) =>
            {
                self.ctrl = false;
                if let Some(window) = &self.window
                    && let Some(path) = rfd::FileDialog::new()
                        .set_parent(window.as_ref())
                        .add_filter(
                            "Model or panorama",
                            &self
                                .importer
                                .extensions()
                                .chain(["hdr", "exr"])
                                .collect::<Vec<_>>(),
                        )
                        .pick_file()
                {
                    self.open(path);
                }
                return;
            }
            WindowEvent::KeyboardInput { ref event, .. }
                if event.state.is_pressed() && !self.ctrl && self.lighting.is_some() =>
            {
                let mut l = self.lighting.clone().unwrap();
                let key = event.logical_key.to_text().unwrap_or("");
                let changed = match key {
                    "[" | "]" => {
                        l.yaw = (l.yaw + if key == "[" { -5. } else { 5. }).rem_euclid(360.);
                        true
                    }
                    "-" | "=" | "+" => {
                        l.ev = (l.ev + if key == "-" { -0.5 } else { 0.5 }).clamp(-12., 12.);
                        true
                    }
                    "b" | "B" => {
                        l.visible = !l.visible;
                        true
                    }
                    "l" | "L" => {
                        l.key = if l.key > 0. { 0. } else { 2.5 };
                        true
                    }
                    _ => false,
                };
                if changed {
                    self.set_lighting(l);
                    return;
                }
            }
            WindowEvent::DroppedFile(path) => {
if path.extension().is_some_and(|x|x.eq_ignore_ascii_case("ies")){if let Err(e)=self.drop_ies(path) && let Some(win)=&self.window{win.set_instance_title(&format!("IES：{e:#}"));}return;}
                if let Some(plugin) = self.materials.dropper.clone()
                    && self.importer.textures.accepts_path(&path)
                {
                    if let (Some(view), Some(model)) = (&self.view, &mut self.active) {
                        if view.trace.is_none() || self.loading {
                            view.window.set_instance_title("请等待光追材质就绪再拖放图片");
                            return;
                        }
                        let size = view.window.inner_size();
                        let width = size.width.max(1) as f32;
                        let height = size.height.max(1) as f32;
                        let Some((x, y)) = drop_position(&view.window, self.pointer.last) else {
                            view.window.set_instance_title("无法获取拖放位置");
                            return;
                        };
                        let point = model
                            .camera
                            .matrix(width / height)
                            .inverse()
                            .project_point3(glam::Vec3::new(
                                2. * x / width - 1.,
                                1. - 2. * y / height,
                                0.,
                            ));
                        let origin = model.camera.eye();
                        let Some(index) = rayweft_view::materials::pick(
                            &mut model._document.world,
                            origin,
                            (point - origin).normalize(),
                        ) else {
                            view.window.set_instance_title("请将图片拖到模型表面");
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
                let pixel = self.view.as_ref().and_then(|v| drop_position(&v.window, self.pointer.last));
                let anchor = match (self.active.is_some(), pixel) {
                    (true, Some((x, y))) => match self.anchor([x, y]) {
                        Ok(a) => Some(a),
                        Err(e) => return self.model_error(el, e),
                    },
                    _ => None,
                };
                self.enqueue_at(path, false, anchor);
                return;
            }
            WindowEvent::ModifiersChanged(m) => {
                self.ctrl = m.state().control_key();
                self.shift = m.state().shift_key();
            }
            WindowEvent::Focused(false) => {
                self.ctrl = false;
                self.pointer = Pointer::default();
            }
            WindowEvent::Resized(_) | WindowEvent::Occluded(false) => {
                if let Some(v) = &mut self.view {
                    v.resize();
                }
                return;
            }
            _ => {}
        }
        if matches!(event,WindowEvent::RedrawRequested) {automation::panel_tick(self);}
        if matches!(event, WindowEvent::RedrawRequested)
            && let Some(view) = &mut self.view
        {
            let tasks = self.status.snapshot();
            if view.panel.is_none() && self.active.is_none() && (self.loading || !tasks.is_empty())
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
        match event {
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed()
                    && !event.repeat
                    && matches!(event.logical_key,Key::Character(ref s) if s.eq_ignore_ascii_case("r")) =>
            {
if let Err(e)=view.set_display(!view.enabled,&model.title){view.window.set_instance_title(&e.to_string());}
            }
            WindowEvent::KeyboardInput { event, .. }
                if self.ctrl
                    && event.state.is_pressed()
                    && !event.repeat
                    && matches!(event.logical_key,Key::Character(ref s) if s.eq_ignore_ascii_case("s")) =>
            {
                if self.shift {
                    self.shift = false;
                    self.ctrl = false;
                    if self.materials.bridge.is_some() && view.trace.is_some() {
                        let _ = self
                            .proxy
                            .send_event(Message::Material(model.id, MaterialEdit::SaveModel));
                    } else {
                        view.window.set_instance_title("保存需要材质服务和已就绪的光追场景");
                    }
                    return;
                }
                self.capture = true;
                view.window.request_redraw();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed()
                    && !event.repeat
                    && matches!(event.logical_key,Key::Character(ref s) if s.eq_ignore_ascii_case("i")) =>
            {
                let mode = if view.trace.is_some() && view.enabled {
                    "Hardware RT"
                } else {
                    "Preview"
                };
                view.window.set_instance_title(&format!(
                    "{} · {}×{} · {} · {} RT frames",
                    model.title, size.width, size.height, mode, self.rt_frames
                ));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                if pressed
                    && button == MouseButton::Left
                    && let Some(panel) = &mut view.panel
                    && panel.material.picking
                    && let Some(p) = self.pointer.last
                {
                    let hit = model.sample_material(p, size);
self.windows.refresh("material");
                    panel.material.select(hit);
                    view.window.request_redraw();
                    return;
                }
                match button {
                    MouseButton::Left=>{self.pointer.rotate=pressed;if pressed{{self.pointer.click=self.pointer.last;}}else if let Some(p)=self.pointer.click.take(){let doc=model.id;if let Err(e)=self.pick_node(doc,[p.x as f32,p.y as f32],true){eprintln!("场景选物：{e}");}return;}}
                    MouseButton::Right => self.pointer.pan = pressed,
                    _ => {}
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(last) = self.pointer.last.replace(position) {
                    let (dx, dy) = ((position.x - last.x) as f32, (position.y - last.y) as f32);
                    if self.pointer.rotate {
                        if let Some(p)=self.pointer.click{if (position.x-p.x).hypot(position.y-p.y)<4.*view.window.scale_factor(){return;}self.pointer.click=None;model.camera.rotate((position.x-p.x)as f32,(position.y-p.y)as f32);}else{model.camera.rotate(dx,dy);}
                    } else if self.pointer.pan {
                        model.camera.pan(dx, dy, size.height as f32);
                    } else {
                        return;
                    }
                    view.window.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                model.camera.zoom(match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 100.,
                });
                view.window.request_redraw();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed()
                    && matches!(event.logical_key,Key::Character(ref s) if s.eq_ignore_ascii_case("f")) =>
            {
                model.camera = model.camera.refit(
                    model.min,
                    model.max,
                    size.width.max(1) as f32 / size.height.max(1) as f32,
                );
                view.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                if self.measure_open && self.tracing {
                    println!("preview_begin={:?}", self.start.elapsed());
                }
                view.sync_enhancement(&mut model._document.world, model.id);
                match view.present(
                    &model.camera,
                    self.lighting.as_ref(),
                    self.materials
                        .panel
                        .as_deref()
                        .filter(|_| view.trace.is_some()),
                ) {
                    Err(e) => self.fail(el, e),
                    Ok(false) => {}
                    Ok(true) => {
                        if let Some(p) = &mut self.imports.preview && view.panel.is_some() {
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
                                if self.rt_frames == 1 {
                                    let path = PathBuf::from(&path);
                                    let settings = photography::Settings {
                                        frames: std::env::var("RAYWEFT_TEST_FRAMES")
                                            .ok()
                                            .and_then(|v| v.parse().ok())
                                            .unwrap_or(8),
                                        exr: !path.is_dir()
                                            && path
                                                .extension()
                                                .is_some_and(|v| v.eq_ignore_ascii_case("exr")),
                                        ev: 0.,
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
                                        denoise: std::env::var_os("RAYWEFT_TEST_RAW").is_none(),
                                        enhanced: std::env::var_os("RAYWEFT_TEST_ENHANCED")
                                            .is_some(),
                                        ..Default::default()
                                    };
                                    let trace = view.trace.as_mut().unwrap();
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
                                        self.photography.batch(
                                            trace,
                                            [size.width, size.height],
                                            settings,
                                            path,
                                            &[
                                                model.camera,
                                                model.camera.with_focal_mm(50.).unwrap(),
                                            ],
                                        )
                                    } else {
                                        self.photography.start(
                                            trace,
                                            model.camera,
                                            [size.width, size.height],
                                            settings,
                                            path,
                                        )
                                    };
                                    match test {
                                        Ok(job) => view.shot = Some(job),
                                        Err(e) => return self.fail(el, e),
                                    }
                                }
                                // 出图期间视口镜头变更不能混入当前相机快照，也不应终止长任务。
                                if self.rt_frames == 12
                                    && std::env::var_os("RAYWEFT_TEST_NAVIGATE").is_some()
                                {
                                    model.camera.rotate(30., 12.);
                                }
                                if std::env::var_os("RAYWEFT_TEST_CANCEL").is_some()
                                    && self.rt_frames >= 12
                                {
                                    if self.rt_frames == 12 && view.shot.is_some() {
                                        view.cancel_shot("验收取消");
                                        return;
                                    }
                                    if view.shot.is_some()
                                        || PathBuf::from(path).exists()
                                        || self.rt_frames != 13
                                    {
                                        return self
                                            .fail(el, anyhow::anyhow!("取消后残留任务或输出"));
                                    }
                                    println!("photo_cancel_resume=ok");
                                    self.frames = 4;
                                    el.exit();
                                    return;
                                }
                                if view.shot.is_some() {
                                    view.window.request_redraw();
                                    return;
                                }
                                let batch = std::env::var_os("RAYWEFT_TEST_BATCH").is_some();
                                let path = PathBuf::from(path);
                                if std::env::var_os("RAYWEFT_TEST_SIZE").is_some() {
                                    if !path.is_file() {
                                        return self.fail(el, anyhow::anyhow!("缺少分块成片"));
                                    }
                                    // 再呈现一帧，验证从工作块恢复交互尺寸。
                                    if self.frames == 0 {
                                        self.frames = 1;
                                        view.window.request_redraw();
                                        return;
                                    }
                                } else if if batch {
                                    self.rt_frames != 17 || !path.join("view-002.png").is_file()
                                } else {
                                    self.rt_frames != 9 || !path.is_file()
                                } {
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
                            if !view.settled() {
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
                                    let pixels = match view.capture(&model.camera) {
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
                                view.trace
                                    .as_ref()
                                    .filter(|_| view.enabled)
                                    .context("EXR 需要光追模式")
                                    .and_then(|t| t.save_live_hdr(&path))
                            } else {
                                view.capture(&model.camera)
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
                                && let Some(trace) = view.trace.as_mut().filter(|_| view.enabled)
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
                                    let dims = [size.width, size.height];
                                    let task = if panel.photo.batch {
                                        self.photography.batch(
                                            trace,
                                            dims,
                                            settings,
                                            path,
                                            &panel.photo.shots,
                                        )
                                    } else {
                                        self.photography.start(
                                            trace,
                                            model.camera,
                                            dims,
                                            settings,
                                            path.with_extension(ext),
                                        )
                                    };
                                    match task {
                                        Ok(job) => {
                                            panel.photo.paused = false;
                                            panel.photo.sequence = job.sequence();
                                            view.shot = Some(job);
                                            panel.photo.progress =
                                                Some((0, settings.frames.into()));
                                            view.samples = 0;
                                        }
                                        Err(e) => panel.photo.status = format!("无法出图：{e}"),
                                    }
                                }
                                view.window.request_redraw();
                                return;
                            }
                            if std::mem::take(&mut panel.photo.cancel) {
                                view.cancel_shot("已取消出图");
                                return;
                            }
                            if let Some(cam) = panel.photo.recall.take() {
                                model.camera = cam;
                                view.window.request_redraw();
                                return;
                            }
                            #[cfg(windows)]
                            if std::mem::take(&mut panel.tools.export_hdr)
                                && let Some(trace) = view.trace.as_ref().filter(|_| view.enabled)
                            {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_parent(view.window.as_ref())
                                    .add_filter("线性 OpenEXR", &["exr"])
                                    .set_file_name("view.exr")
                                    .save_file()
                                {
                                    let path = path.with_extension("exr");
                                    panel.tools.message = Some(match trace.save_live_hdr(&path) {
                                        Ok(()) => format!("已保存 {}", path.display()),
                                        Err(e) => format!("保存失败（请使用新文件名）：{e}"),
                                    });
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
                            if let Some(req) = panel.browser.request.take() {
                                self.request(req);
                                return;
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
                                .capture(&model.camera)
                                .and_then(|img| save_png(&path, img))
                            {
                                Ok(()) => format!("Saved {}", path.display()),
                                Err(e) => format!("Save failed: {e}"),
                            };
                            view.window
                                .set_title(&format!("{} · {status}", model.title));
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
                                    .capture(&model.camera)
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
    let photography = ctx.try_service::<photography::Photography>()?;
    let mut args = std::env::args_os().skip(1);
    let mut first = args.next();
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
        materials.bridge.is_some(),
        materials.panel.is_some(),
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
        picking:ctx.try_service()?,
        trees:ctx.try_service()?,outliner:Default::default(),
windows:panel_host::Host::new(ctx.try_service()?),
photometry:ctx.try_service()?,
        modifiers:ctx.try_service()?,
        gizmos:ctx.try_service::<gizmos::Gizmos>()?,
        transforms:ctx.try_service::<rayweft_view::transforms::Transforms>()?,
        status,
        start,
        proxy: events.create_proxy(),
        importer,
        catalog,
        tools,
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
        imports:Default::default(),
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
        ctrl: false,
        shift: false,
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
    let result = events.run_app(&mut app);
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
    b: &Bridge,
    cmd: MaterialEdit,
    window: &Window,
    proxy: EventLoopProxy<Message>,
    catalog: Arc<rayweft_view::texture_plugins::Catalog>,
) -> Result<()> {
    use rayweft_material_api::MaterialService;
    use rayweft_view::archive::{self, Export};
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
        dialog
            .add_filter("贴图", &catalog.suffixes())
            .pick_file()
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
        let contents = b.export(&model._document.world, only)?;
        let export = Export::capture(&mut model._document.world, contents, only.is_none())?;
        window.set_title("正在导出开放标准资产…");
        rayon::spawn(move || {
            let result = export.save(&path);
            let _ = proxy.send_event(match result {
                Ok(()) => Message::Saved(id, format!("已保存 {}", path.display())),
                Err(e) => Message::DropError(id, format!("保存失败：{e:#}")),
            });
        });
    } else {
        b.snapshot().context("材质未就绪")?;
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
        rayweft_view::transforms::TransformPlugin, (),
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
