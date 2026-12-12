mod viewport;
use anyhow::{Context as _, Result};
use cordis::{BoxError, Context, PreparedPlugin};
use rayweft_view::{
    camera::Orbit,
    import::{GlbImporter, ImportPlugin},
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
    path: PathBuf,
    document: Document,
    raster: RasterData,
}
enum Message {
    Device(Box<Result<Gpu>>),
    Loaded(u64, Box<Result<Loaded>>),
}
struct ActiveModel {
    _document: Document,
    camera: Orbit,
    min: glam::Vec3,
    max: glam::Vec3,
}
#[derive(Default)]
struct Pointer {
    last: Option<PhysicalPosition<f64>>,
    rotate: bool,
    pan: bool,
}
struct App {
    start: Instant,
    proxy: EventLoopProxy<Message>,
    importer: Arc<GlbImporter>,
    window: Option<Arc<Window>>,
    view: Option<Viewport>,
    pending: Option<Loaded>,
    active: Option<ActiveModel>,
    generation: u64,
    pointer: Pointer,
    first: bool,
    smoke: bool,
    frames: u32,
    error: Option<anyhow::Error>,
}
impl App {
    fn open(&mut self, path: PathBuf) {
        self.generation += 1;
        self.pending = None;
        let generation = self.generation;
        let proxy = self.proxy.clone();
        let importer = self.importer.clone();
        if let Some(window) = &self.window {
            window.set_title("Rayweft View · Loading…");
        }
        std::thread::spawn(move || {
            let load = || -> Result<Loaded> {
                let mut document = importer.open(&path)?;
                let raster = document.extract()?;
                Ok(Loaded {
                    path,
                    document,
                    raster,
                })
            };
            let _ = proxy.send_event(Message::Loaded(generation, Box::new(load())));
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
            w.set_title(&format!("Rayweft View · {e} · Drop another GLB"));
        }
    }
    fn activate(&mut self) -> Result<()> {
        // GPU 与文件解析并行完成。新网格成功上传后再替换当前文档。
        let Some(view) = &mut self.view else {
            return Ok(());
        };
        let Some(Loaded {
            document,
            raster,
            path,
        }) = self.pending.take()
        else {
            return Ok(());
        };
        view.upload(&raster)?;
        let size = view.window.inner_size();
        let (min, max) = (raster.min, raster.max);
        let camera = Orbit::fit(
            min,
            max,
            size.width.max(1) as f32 / size.height.max(1) as f32,
        );
        self.active = Some(ActiveModel {
            _document: document,
            camera,
            min,
            max,
        });
        self.first = true;
        view.window.set_title(&format!(
            "{} · {} triangles · Preview — Rayweft View",
            path.file_name().unwrap_or_default().to_string_lossy(),
            raster.indices.len() / 3
        ));
        Ok(())
    }
}
impl ApplicationHandler<Message> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        match el.create_window(
            Window::default_attributes()
                .with_title("Rayweft View · Drop a GLB")
                .with_inner_size(LogicalSize::new(1100., 720.)),
        ) {
            Ok(w) => self.window = Some(Arc::new(w)),
            Err(e) => self.fail(el, e.into()),
        }
    }
    fn user_event(&mut self, el: &ActiveEventLoop, event: Message) {
        match event {
            Message::Device(result) => {
                let view = (*result).and_then(|gpu| {
                    Viewport::new(self.window.clone().context("window missing")?, gpu)
                });
                match view {
                    Ok(v) => self.view = Some(v),
                    Err(e) => return self.fail(el, e),
                }
                println!("device+surface={:?}", self.start.elapsed());
            }
            Message::Loaded(id, result) => {
                if id != self.generation {
                    return;
                }
                match *result {
                    Ok(model) => self.pending = Some(model),
                    Err(e) => return self.model_error(el, e),
                }
                println!("geometry={:?}", self.start.elapsed());
            }
        }
        if let Err(e) = self.activate() {
            self.model_error(el, e);
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                el.exit();
                return;
            }
            WindowEvent::DroppedFile(path) => {
                self.open(path);
                return;
            }
            WindowEvent::Focused(false) => self.pointer = Pointer::default(),
            WindowEvent::Resized(_) | WindowEvent::Occluded(false) => {
                if let Some(v) = &mut self.view {
                    v.resize();
                }
                return;
            }
            _ => {}
        }
        let (Some(view), Some(model)) = (&mut self.view, &mut self.active) else {
            return;
        };
        let size = view.window.inner_size();
        match event {
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                match button {
                    MouseButton::Left => self.pointer.rotate = pressed,
                    MouseButton::Right => self.pointer.pan = pressed,
                    _ => {}
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(last) = self.pointer.last.replace(position) {
                    let (dx, dy) = ((position.x - last.x) as f32, (position.y - last.y) as f32);
                    if self.pointer.rotate {
                        model.camera.rotate(dx, dy);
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
                model.camera = Orbit::fit(
                    model.min,
                    model.max,
                    size.width.max(1) as f32 / size.height.max(1) as f32,
                );
                view.window.request_redraw();
            }
            WindowEvent::RedrawRequested => match view.present(&model.camera) {
                Err(e) => self.fail(el, e),
                Ok(false) => {}
                Ok(true) => {
                    if self.first {
                        self.first = false;
                        println!("first_present_submitted={:?}", self.start.elapsed());
                    }
                    if self.smoke {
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
            },
            _ => {}
        }
    }
}
fn run(start: Instant, importer: Arc<GlbImporter>) -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let smoke = first.as_deref() == Some(std::ffi::OsStr::new("--smoke"));
    let file = if smoke {
        Some(args.next().context("--smoke requires a GLB path")?)
    } else {
        first
    };
    let events = EventLoop::<Message>::with_user_event().build()?;
    let proxy = events.create_proxy();
    std::thread::spawn(move || {
        let _ = proxy.send_event(Message::Device(Box::new(Gpu::new())));
    });
    let mut app = App {
        start,
        proxy: events.create_proxy(),
        importer,
        window: None,
        view: None,
        pending: None,
        active: None,
        generation: 0,
        pointer: Pointer::default(),
        first: false,
        smoke,
        frames: 0,
        error: None,
    };
    if let Some(path) = file {
        app.open(path.into());
    }
    events.run_app(&mut app)?;
    if let Some(e) = app.error {
        return Err(e);
    }
    anyhow::ensure!(!smoke || app.frames >= 4, "smoke test interrupted");
    Ok(())
}
fn main() -> Result<(), BoxError> {
    let start = Instant::now();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()?;
    let ctx = Context::new();
    let plugin = runtime.block_on(ctx.spawn(PreparedPlugin::from_input(ImportPlugin, ())))?;
    let result = ctx
        .try_service::<GlbImporter>()
        .map_err(anyhow::Error::from)
        .and_then(|importer| run(start, importer));
    runtime.block_on(plugin.dispose())?;
    result.map_err(Into::into)
}
