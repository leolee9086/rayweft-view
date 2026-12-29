//! Cordis 仅保存绘制和可见性协议；原生窗口和交换链只属于事件线程。
mod pinned;
use crate::{App, tool_window::ToolWindow};
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service};
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
};
use winit::{event::WindowEvent, event_loop::ActiveEventLoop, window::WindowId};
pub(crate) fn register_inputs(
    ctx: &Context,
    bus: &Arc<cordis_commands::Commands>,
    host: &crate::automation::Main,
) -> Result<()> {
    use crate::{
        input::{Binding, CTRL, SHIFT, Scope, Trigger, key, mouse, wheel},
        window_group::InstanceTitle,
    };
    use winit::{event::MouseButton as M, keyboard::KeyCode as K};
    host.bind(
        ctx,
        bus,
        "window_fullscreen",
        Binding::on(
            "切换全屏",
            Scope::VIEW,
            Trigger::Press,
            [key(K::F11)],
            |a: &mut App, _| {
                crate::fullscreen(a.window.as_ref().context("等待窗口")?);
                Ok(())
            },
        ),
        crate::automation::press,
    )?;
    host.bind(
        ctx,
        bus,
        "frame_info",
        Binding::on(
            "显示视口信息",
            Scope::VIEW,
            Trigger::Press,
            [key(K::KeyI)],
            |a: &mut App, _| {
                {
                    let view = a.view.as_ref().context("等待窗口")?;
                    let model = a.active.as_ref().context("等待模型")?;
                    let size = view.window.inner_size();
                    let mode = if view.trace.is_some() && view.enabled {
                        "Hardware RT"
                    } else {
                        "Preview"
                    };
                    view.window.set_instance_title(&format!(
                        "{} · {}×{} · {} · {} RT frames",
                        model.title, size.width, size.height, mode, a.rt_frames
                    ));
                }
                Ok(())
            },
        ),
        crate::automation::press,
    )?;
    let ui = Scope::region("egui", "基础操作 · 界面");
    Binding::native("按钮、选择与文本定位", ui, "单击", [mouse(M::Left)]).mount_local_only(
        ctx,
        bus,
        "ui_activate",
        "由 egui 依当前焦点和指针处理，不注入系统输入",
    )?;
    Binding::native("滑块、选中文字、调整数值", ui, "拖动", [mouse(M::Left)]).mount_local_only(
        ctx,
        bus,
        "ui_drag",
        "由 egui 依当前焦点和指针处理，不注入系统输入",
    )?;
    Binding::native("滚动面板", ui, "滚动", [wheel(true), wheel(false)]).mount_local_only(
        ctx,
        bus,
        "ui_scroll",
        "由 egui 依当前焦点和指针处理，不注入系统输入",
    )?;
    Binding::native(
        "切换控件焦点",
        ui,
        "按下",
        [key(K::Tab), key(K::Tab).with(SHIFT)],
    )
    .mount_local_only(
        ctx,
        bus,
        "ui_focus",
        "由 egui 依当前焦点和指针处理，不注入系统输入",
    )?;
    for (name, title, k) in [
        ("ui_copy", "文本框复制", K::KeyC),
        ("ui_cut", "文本框剪切", K::KeyX),
        ("ui_paste", "文本框粘贴", K::KeyV),
        ("ui_select_all", "文本框全选", K::KeyA),
        ("ui_undo", "文本框撤销", K::KeyZ),
    ] {
        Binding::native(title, ui, "文本编辑", [key(k).with(CTRL)]).mount_local_only(
            ctx,
            bus,
            name,
            "由 egui 依当前焦点和指针处理，不注入系统输入",
        )?;
    }
    Binding::native(
        "文本框重做",
        ui,
        "文本编辑",
        [key(K::KeyZ).with(CTRL | SHIFT)],
    )
    .mount_local_only(
        ctx,
        bus,
        "ui_redo",
        "由 egui 依当前焦点和指针处理，不注入系统输入",
    )
}
type Key = &'static str;
#[derive(Clone, Copy)]
pub struct Spec {
    pub key: Key,
    pub title: Key,
    pub visible: fn(&App) -> bool,
    pub toggle: fn(&mut App, bool),
    pub show: fn(&mut App, &mut egui::Ui),
}
#[derive(Default)]
pub struct Panels(RwLock<Arc<BTreeMap<Key, Spec>>>);
impl Service for Panels {
    const NAME: &'static str = "rayweft/editor/panels";
}
impl Panels {
    pub fn register(self: &Arc<Self>, ctx: &Context, s: Spec) -> Result<()> {
        let mut all = self.0.write().unwrap();
        ensure!(
            !s.key.is_empty() && !all.contains_key(s.key),
            "窗口标识为空或重复：{}",
            s.key
        );
        let weak = Arc::downgrade(self);
        ctx.effect_sync(move || {
            if let Some(api) = weak.upgrade() {
                Arc::make_mut(&mut api.0.write().unwrap()).remove(s.key);
            }
        })?;
        Arc::make_mut(&mut all).insert(s.key, s);
        Ok(())
    }
    fn contains(&self, key: &str) -> bool {
        self.0.read().unwrap().contains_key(key)
    }
    fn snapshot(&self) -> Arc<BTreeMap<Key, Spec>> {
        self.0.read().unwrap().clone()
    }
}
pub struct HostPlugin;
impl Plugin for HostPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let _service = ctx
            .provide(Arc::new(Panels::default()))
            .map_err(std::io::Error::other)?;
        Ok(())
    }
}
pub struct Builtins;
impl Plugin for Builtins {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let api = ctx.try_service::<Panels>().map_err(std::io::Error::other)?;
        for s in specs() {
            api.register(&ctx, s).map_err(std::io::Error::other)?;
        }
        Ok(())
    }
}
fn specs() -> Vec<Spec> {
    macro_rules! panel {
        ($key:literal, $title:literal, $($field:ident).+, $show:expr) => {
            Spec {
                key: $key, title: $title,
                visible: |a| a.view.as_ref().and_then(|v| v.panel.as_ref()).is_some_and(|p| p.$($field).+),
                toggle: |a, open| {
                    if let Some(p) = a.view.as_mut().and_then(|v| v.panel.as_mut()) {
                        p.$($field).+ = open;
                    }
                },
                show: $show,
            }
        };
    }
    vec![
        Spec {
            key: "tree",
            title: "实体树",
            visible: |a| a.outliner.open,
            toggle: |a, b| {
                a.outliner.open = b;
                if !b {
                    a.outliner.model.cancel_edit();
                }
            },
            show: |a, ui| {
                let Some(m) = &mut a.active else {
                    ui.label("等待场景");
                    return;
                };
                let document = m.id;
                let camera = rayweft_view::transforms::active_camera(&m._document.world);
                let w = &mut m._document.world;
                let panel = a.view.as_mut().and_then(|v| v.panel.as_mut());
                // 窗口互相独立。主视口正在确认时仍显示树，但不让结构动作穿过对话框。
                if panel
                    .as_ref()
                    .is_some_and(|p| p.selection_edit.modal() || p.collaboration.modal())
                {
                    ui.disable();
                }
                let click =
                    a.outliner
                        .model
                        .show(ui, w, camera, panel.as_deref().map(|p| &p.transform));
                #[cfg(windows)]
                if a.outliner.model.save_selection || a.outliner.model.save_row.is_some() {
                    return;
                }
                let status = if let Some(marks) = a.outliner.model.marks.take() {
                    let Some(p) = panel else { return };
                    let status = p.transform.change_marks(w, marks);
                    if status.is_ok() {
                        a.outliner.model.selected = a.trees.selected(w);
                        p.transform.prepare_targets(&a.trees, w);
                        a.windows.refresh("properties");
                    }
                    status
                } else if let Some(id) = click {
                    let bookmark = w.get::<rayweft_view::camera::Bookmark>(id).is_some();
                    a.select_node(id).and_then(|_| {
                        if bookmark {
                            crate::automation::camera::submit(
                                a,
                                document,
                                rayweft_view::transforms::CameraEdit::FromEntity(id),
                            )?;
                        }
                        Ok(())
                    })
                } else if let Some(action) = a.outliner.model.action.take() {
                    let operation = matches!(&action, crate::transform_panel::Action::Operation(_));
                    let api = a.transforms.clone();
                    let result = crate::automation::execute_transform(a, document, &api, action);
                    // 新建裁剪框后打开属性便于调整范围；批量建组和拖动不应打断树窗操作。
                    let created_clip = operation
                        && matches!(&result, Ok(cordis_commands::Output::Json(value))
                        if value.get("entity").is_some() && a.active.as_ref().is_some_and(|m| {
                            a.trees.editing_filter(&m._document.world)
                        }));
                    if created_clip && let Some(p) = a.view.as_mut().and_then(|v| v.panel.as_mut())
                    {
                        p.transform.open = true;
                        p.transform.refresh = true;
                        a.windows.refresh("properties");
                    }
                    result.map(drop)
                } else {
                    return;
                };
                a.outliner.model.error = status.err().map(|e| e.to_string());
                ui.ctx().request_repaint();
                if let Some(v) = &a.view {
                    v.window.request_redraw();
                }
            },
        },
        Spec {
            key: "properties",
            title: "实体属性",
            visible: |a| {
                a.view
                    .as_ref()
                    .and_then(|v| v.panel.as_ref())
                    .is_some_and(|p| p.transform.open)
            },
            toggle: |a, open| {
                if let Some(p) = a.view.as_mut().and_then(|v| v.panel.as_mut()) {
                    p.transform.open = open;
                    p.transform.refresh = open;
                    if !open {
                        p.transform.cancel_drag();
                    }
                }
            },
            show: |a, ui| {
                if let Some(v) = &mut a.view
                    && let Some(p) = &mut v.panel
                {
                    if let Some(m) = a.active.as_mut() {
                        p.transform
                            .prepare_targets(&a.trees, &mut m._document.world);
                    }

                    let repaint = p.transform.show(ui, |marked| {
                        ensure!(!a.loading, "等待场景就绪");
                        let model = a.active.as_ref().context("等待文档")?;
                        a.transforms
                            .selection_center_handles(&model._document.world, marked)
                    });
                    if let Some(model) = &mut a.active {
                        let world = &mut model._document.world;
                        if let Some(change) = p.transform.mark_request.take() {
                            match p.transform.change_marks(world, change) {
                                Ok(()) => {
                                    a.outliner.model.selected = a.trees.selected(world);
                                    a.windows.refresh("tree");
                                }
                                Err(e) => p.transform.error = Some(e.to_string()),
                            }
                        }
                        match p.transform.take_pin(world) {
                            Ok(Some(pin)) => a.windows.copies.pending = Some(pin),
                            Ok(None) => {}
                            Err(e) => p.transform.error = Some(e.to_string()),
                        }
                    }

                    if repaint {
                        v.window.request_redraw();
                    }
                }
            },
        },
        panel!("photo", "摄像出图", photo.open, |a, ui| {
            if let Some(v) = &mut a.view {
                let preparing_views = v.preparing_views();
                let Some(p) = &mut v.panel else { return };
                let prev = p.photo.paused;
                let Some(model) = a.active.as_mut() else {
                    ui.label("请先打开模型");
                    return;
                };
                let current = photo_view(v.shot.as_ref(), model.camera, v.window.inner_size());
                p.photo
                    .show(ui, current, &mut model._document.world, preparing_views);
                if prev != p.photo.paused || p.photo.cancel {
                    v.window.request_redraw();
                }
                // 仍在本次面板事件内绑定文档号，不把实体号留到下一帧的另一份文档。
                let document = model.id;
                let action = p
                    .photo
                    .remove
                    .take()
                    .map(|id| crate::transform_panel::Action::Delete(id.to_bits().to_string()))
                    .or_else(|| {
                        p.photo
                            .recall
                            .take()
                            .map(crate::transform_panel::Action::Camera)
                    });
                if let Some(action) = action {
                    let api = a.transforms.clone();
                    let result = crate::automation::execute_transform(a, document, &api, action);
                    if let Some(v) = &mut a.view {
                        if let Err(e) = result
                            && let Some(p) = &mut v.panel
                        {
                            p.photo.status = format!("编辑相机失败：{e}");
                        }
                        v.window.request_redraw();
                    }
                    a.windows.refresh("photo");
                }
            }
        }),
        panel!(
            "browser",
            "在线天球 · Poly Haven",
            browser_open,
            |a, ui| a.browser.show(ui)
        ),
        panel!("shortcuts", "命令与快捷键", shortcuts, |a, ui| {
            a.shortcuts_ui(ui);
        }),
        panel!("tools", "查看工具", tools.visible, |a, ui| {
            if let Some(v) = &mut a.view
                && let Some(p) = &mut v.panel
            {
                // UI 只编辑本帧副本；渲染和 SVG 使用同一份已提交的视口样式。
                let mut selection = v.selection_style;
                let old_status = v.overlay.enabled();
                p.tools.show(ui, &mut v.overlay, &mut selection);
                let changed = selection != v.selection_style;
                if changed {
                    v.selection_style = selection;
                }
                if old_status != v.overlay.enabled()
                    || changed
                    || p.tools.fullscreen
                    || p.tools.direction.is_some()
                {
                    v.window.request_redraw();
                }
            }
        }),
        panel!(
            "plugins",
            "导入插件 · glTF 纹理",
            plugins_visible,
            |a, ui| {
                a.texture_plugins_ui(ui);
            }
        ),
        panel!("environment", "环境光照", open, |a, ui| {
            let sky = a.lighting().cloned();
            if let Some(v) = &mut a.view
                && let Some(p) = &mut v.panel
            {
                p.environment_ui(ui, sky.as_ref());
                if p.pick || p.pending.is_some() {
                    v.window.request_redraw();
                }
            }
        }),
    ]
}

/// 面板和重绘戳用同一来源。已经发布的画面可能落后于当前编辑，不能拿它回填相机。
fn photo_view(
    shot: Option<&crate::photography::ActiveShot>,
    camera: rayweft_view::camera::Orbit,
    size: winit::dpi::PhysicalSize<u32>,
) -> Option<(rayweft_view::camera::Orbit, [u32; 2])> {
    if let Some(task) = shot {
        let plan = &task.job.request.plan;
        return Some((plan.view.camera, plan.size));
    }
    (size.width > 0 && size.height > 0).then_some((camera, [size.width, size.height]))
}

struct Live {
    win: ToolWindow,
    frames: u64,
}
// 只有摄影窗当前显示的状态发生变化时才请求重绘。
#[derive(PartialEq)]
struct PhotoStamp {
    view: Option<(rayweft_view::camera::Orbit, [u32; 2])>,
    progress: Option<(u64, u64)>,
    page_progress: Option<crate::render_session::PageProgress>,
    sequence: (usize, usize),
    paused: bool,
    preparing: bool,
    preparing_views: bool,
    open_cuts: usize,
    displayed: Option<crate::render_session::Stamp>,
    ready: bool,
}

pub struct Host {
    api: Arc<Panels>,
    live: BTreeMap<Key, Live>,
    copies: pinned::Copies,
    ready: Option<(bool, bool)>,
    picking: bool,
    photo: Option<PhotoStamp>,
}
impl Host {
    pub fn new(api: Arc<Panels>) -> Self {
        Self {
            api,
            live: Default::default(),
            copies: Default::default(),
            ready: None,
            picking: false,
            photo: None,
        }
    }
    pub fn context(&self, key: &str) -> Option<&egui::Context> {
        self.live.get(key).map(|l| l.win.context())
    }
    pub fn clear(&mut self) {
        self.live.clear();
        self.copies = Default::default();
    }
    pub fn registered(&self, key: &str) -> bool {
        self.api.contains(key)
    }
    pub fn open(&self, key: &str) -> bool {
        self.live.contains_key(key)
    }
    pub fn frames(&self, key: &str) -> u64 {
        self.live.get(key).map_or(0, |l| l.frames)
    }
    pub fn refresh(&self, key: &str) {
        if let Some(l) = self.live.get(key) {
            l.win.window.request_redraw();
        }
    }
}
impl App {
    pub fn panel_command(
        &mut self,
        key: Option<&str>,
        open: Option<bool>,
    ) -> Result<serde_json::Value> {
        let specs = self.windows.api.snapshot();
        if let Some(open) = open {
            let s = specs
                .get(key.context("请提供面板标识")?)
                .context("面板未注册")?;
            ensure!(
                self.view.as_ref().is_some_and(|v| v.panel.is_some()),
                "等待界面"
            );
            (s.toggle)(self, open);
            self.view.as_ref().unwrap().window.request_redraw();
        }
        Ok(serde_json::Value::Array(specs.values().map(|s|serde_json::json!({"key":s.key,"title":s.title,"requested":(s.visible)(self),"open":self.windows.open(s.key),"frames":self.windows.frames(s.key)})).collect()))
    }
    pub fn sync_windows(&mut self, el: &ActiveEventLoop) {
        let specs = self.windows.api.snapshot();
        self.sync_material_window(specs.contains_key("material"));
        self.open_copy(el);
        self.sync_copies();
        // 仅比较可见窗口实际依赖的轻量数据，避免将主视口累积帧率传递给工具窗。
        if let Some(v) = &self.view
            && let Some(p) = &v.panel
        {
            let ready = (p.tools.hdr_ready, v.trace.is_some());
            if self.windows.picking != p.material.picking {
                self.windows.picking = p.material.picking;
                self.windows.refresh("material");
            }
            if self.windows.ready != Some(ready) {
                self.windows.ready = Some(ready);
                for key in ["tools", "photo", "material"] {
                    self.windows.refresh(key);
                }
            }
            let stamp = PhotoStamp {
                view: self
                    .active
                    .as_ref()
                    .and_then(|m| photo_view(v.shot.as_ref(), m.camera, v.window.inner_size())),
                progress: p.photo.progress,
                page_progress: p.photo.page_progress,
                sequence: p.photo.sequence,
                paused: p.photo.paused,
                preparing: p.photo.preparing,
                preparing_views: v.preparing_views(),
                open_cuts: p.photo.open_cuts,
                displayed: p.photo.displayed,
                ready: p.photo.ready,
            };
            if self.windows.photo.as_ref() != Some(&stamp) {
                self.windows.photo = Some(stamp);
                self.windows.refresh("photo");
            }
            if self.windows.open("browser") && !p.browser_open {
                self.browser.release_textures();
            }
        }
        self.windows.live.retain(|k, _| specs.contains_key(k));
        for s in specs.values() {
            if !(s.visible)(self) {
                if s.key == "shortcuts" && self.windows.open(s.key) {
                    self.input.close_settings();
                }
                self.windows.live.remove(s.key);
                continue;
            }
            if self.windows.open(s.key) {
                continue;
            }
            let Some(v) = &self.view else {
                return;
            };
            match ToolWindow::new(el, v, s.title) {
                Ok(win) => {
                    self.windows.live.insert(s.key, Live { win, frames: 0 });
                }
                Err(e) => {
                    (s.toggle)(self, false);
                    eprintln!("{}：{e}", s.title);
                }
            }
        }
    }
    pub fn tool_event(&mut self, id: WindowId, event: WindowEvent) -> Result<()> {
        let Some(key) = self
            .windows
            .live
            .iter()
            .find_map(|(&k, l)| (l.win.window.id() == id).then_some(k))
        else {
            return self.copy_event(id, event);
        };
        let Some(&spec) = self.windows.api.snapshot().get(key) else {
            return Ok(());
        };
        self.refresh_inputs();
        if key == "shortcuts" && self.input.recording(&event) {
            self.windows.refresh(key);
            return Ok(());
        }
        if key == "properties" {
            let signal = self.input.tools.event(&event);
            if self
                .view
                .as_ref()
                .and_then(|v| v.panel.as_ref())
                .is_some_and(|p| p.transform.numeric_dragging())
                && let Some(r) = self.input.local(crate::transform_panel::NUMERIC, signal)
            {
                self.dispatch(&r, crate::input::Pulse::Press(1.))?;
                self.windows.refresh(key);
                return Ok(());
            }
        }
        if matches!(event, WindowEvent::CloseRequested) {
            (spec.toggle)(self, false);
            if let Some(v) = &self.view {
                v.window.request_redraw();
            }
            return Ok(());
        }
        let live = self.windows.live.get_mut(key).unwrap();
        live.win.event(&event);
        if !matches!(event, WindowEvent::RedrawRequested) || !(spec.visible)(self) {
            return Ok(());
        }
        // 暂借窗口，避免在绘制期间持有注册表锁；GPU 句柄仅增加引用计数。
        let Some(v) = &self.view else { return Ok(()) };
        let gpu = (v.instance.clone(), v.device.clone(), v.queue.clone());
        let mut l = self.windows.live.remove(key).unwrap();
        let result = l.win.draw(&gpu, |ui| (spec.show)(self, ui));
        if matches!(result, Ok(true)) {
            l.frames += 1;
        }
        self.windows.live.insert(key, l);
        // 工具窗的点击归当前事件。等 egui 完成所有布局并还回窗口后，
        // 当场冻结选区、机位或线性帧，不借下一次主视口重绘传递命令。
        #[cfg(windows)]
        if matches!(result, Ok(true)) {
            match key {
                "tree" => {
                    if let Some(row) = self.outliner.model.save_row.take() {
                        let result =
                            self.open_selection_save(crate::selection_save::Target::Row(row));
                        self.finish_selection_save(result, true);
                    } else if std::mem::take(&mut self.outliner.model.save_selection)
                        && let Err(e) = self.queue_selection_save()
                    {
                        self.asset_receipt(true, Err(e));
                    }
                }
                "properties" => {
                    let request = self
                        .view
                        .as_mut()
                        .and_then(|v| v.panel.as_mut())
                        .and_then(|p| p.transform.save_request.take());
                    if let Some(request) = request {
                        let target = match request {
                            crate::transform_panel::SaveRequest::Row(id) => {
                                crate::selection_save::Target::Row(id)
                            }
                            crate::transform_panel::SaveRequest::Handles(handles) => {
                                crate::selection_save::Target::Handles(handles)
                            }
                        };
                        let result = self.open_selection_save(target);
                        self.finish_selection_save(result, false);
                    }
                }
                "material" => {
                    if let Some((id, cmd)) = self
                        .view
                        .as_mut()
                        .and_then(|v| v.panel.as_mut())
                        .and_then(|p| p.material_file.take())
                    {
                        self.receive_material(id, cmd);
                    }
                }
                "tools" | "photo" => self.panel_output(key),
                _ => {}
            }
        }
        if key == "browser" {
            self.dispatch_sky();
        }
        // 同一事件里提交滑块，不能等到主视口重绘才使旧下载失效。
        if key == "environment"
            && let Some(next) = self
                .view
                .as_mut()
                .and_then(|v| v.panel.as_mut())
                .and_then(|p| p.pending.take())
        {
            // set_lighting 已在窗口报告错误；面板下一帧仍读取最后一次提交。
            let _ = self.set_lighting(next);
        }
        // 等 egui 完成整帧（可能有多次布局）并归还窗口，再消费属性操作。
        // 不等待主视口下一帧，避免快速调节覆盖上一个值，也能立即回显提交错误。
        if key == "properties"
            && matches!(result, Ok(true))
            && self
                .view
                .as_ref()
                .and_then(|v| v.panel.as_ref())
                .is_some_and(|p| p.transform.pending.is_some())
        {
            crate::automation::sync_properties(self);
        }
        result.map(|_| ())
    }

    /// 右键另存后刷新主窗的选集投影；树行目标可能刚由另存入口替换了 ECS 选集。
    #[cfg(windows)]
    fn finish_selection_save(&mut self, result: Result<()>, tree_feedback: bool) {
        if let Err(e) = result {
            if tree_feedback {
                self.asset_receipt(true, Err(e));
            } else {
                if let Some(p) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
                    p.transform.error = Some(format!("{e:#}"));
                }
                self.windows.refresh("properties");
                if let Some(v) = &self.view {
                    v.window.request_redraw();
                }
            }
            return;
        }
        if let Some(model) = &self.active {
            let w = &model._document.world;
            if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
                panel.transform.sync_selection(w);
                panel.transform.refresh = panel.transform.open;
            }
            self.outliner.model.selected = self.trees.selected(w);
        }
        self.windows.refresh("tree");
        self.windows.refresh("properties");
        if let Some(v) = &self.view {
            v.window.request_redraw();
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/panel_host.rs"]
mod tests;
