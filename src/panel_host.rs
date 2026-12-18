//! Cordis 仅保存绘制和可见性协议；原生窗口和交换链只属于事件线程。
use crate::{App, tool_window::ToolWindow};
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service};
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
};
use winit::{event::WindowEvent, event_loop::ActiveEventLoop, window::WindowId};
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
            toggle: |a, b| a.outliner.open = b,
            show: |a, ui| {
                let Some(m) = &mut a.active else {
                    ui.label("等待场景");
                    return;
                };
                let document=m.id;
                let tree = a.trees.get(&mut m._document.world);
                let click=a.outliner.model.show(ui,tree);
                let status=if let Some(id)=click{a.select_node(id).map(drop)}
                else if let Some(action)=a.outliner.model.action.take(){
                    let api=a.transforms.clone();
                    crate::automation::execute_transform(a,document,&api,action).map(drop)
                }else{return};
                a.outliner.model.error=status.err().map(|e|e.to_string());
                ui.ctx().request_repaint();
                if let Some(v)=&a.view{v.window.request_redraw();}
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
                    p.transform.show(ui);
                    if p.transform.pending.is_some() {
                        v.window.request_redraw();
                    }
                }
            },
        },
        panel!("photo", "摄像出图", photo.open, |a, ui| {
            if let Some(v) = &mut a.view
                && let Some(p) = &mut v.panel
            {
                let prev = p.photo.paused;
                p.photo.show(ui, p.tools.frame_args, p.tools.hdr_ready);
                if prev != p.photo.paused
                    || p.photo.start
                    || p.photo.cancel
                    || p.photo.recall.is_some()
                {
                    v.window.request_redraw();
                }
            }
        }),
        panel!(
            "browser",
            "在线天球 · Poly Haven",
            browser.open,
            |a, ui| {
                if let Some(v) = &mut a.view
                    && let Some(p) = &mut v.panel
                {
                    p.browser.show(ui);
                    if p.browser.request.is_some() {
                        v.window.request_redraw();
                    }
                }
            }
        ),
        panel!("material", "材质调节", material.open, |a, ui| {
            if let Some(v) = &mut a.view
                && let Some(p) = &mut v.panel
            {
                let before = p.material.picking;
                if let Some(client) = a.materials.panel.as_deref().filter(|_| v.trace.is_some()) {
                    p.material.show(ui, client, v.enabled);
                } else {
                    ui.label("当前场景尚无可用的材质绑定");
                }
                if before != p.material.picking || !p.material.open {
                    v.window.request_redraw();
                }
            }
        }),
        panel!("tools", "查看工具", tools.visible, |a, ui| {
            if let Some(v) = &mut a.view
                && let Some(p) = &mut v.panel
            {
                p.tools.show(ui);
                if p.tools.fullscreen || p.tools.direction.is_some() || p.tools.export_hdr {
                    v.window.request_redraw();
                }
            }
        }),
        panel!(
            "plugins",
            "导入插件 · glTF 纹理",
            plugins_visible,
            |a, ui| {
                if let Some(p) = a.view.as_mut().and_then(|v| v.panel.as_mut()) {
                    p.plugins_ui(ui);
                }
            }
        ),
        panel!("environment", "环境光照", open, |a, ui| {
            if let Some(v) = &mut a.view
                && let Some(p) = &mut v.panel
            {
                p.environment_ui(ui, a.lighting.as_ref());
                if p.pick || p.pending.is_some() {
                    v.window.request_redraw();
                }
            }
        }),
    ]
}
struct Live {
    win: ToolWindow,
    frames: u64,
}
pub struct Host {
    api: Arc<Panels>,
    live: BTreeMap<Key, Live>,
    ready: Option<(bool, bool)>,
    picking: bool,
    photo: Option<(
        Option<(rayweft_view::camera::Orbit, [u32; 2])>,
        Option<(u64, u64)>,
        (usize, usize),
        bool,
    )>,
}
impl Host {
    pub fn new(api: Arc<Panels>) -> Self {
        Self {
            api,
            live: Default::default(),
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
            let stamp = (
                p.tools.frame_args,
                p.photo.progress,
                p.photo.sequence,
                p.photo.paused,
            );
            if self.windows.photo != Some(stamp) {
                self.windows.photo = Some(stamp);
                self.windows.refresh("photo");
            }
            if !p.material.open
                && self.windows.open("material")
                && let Some(p) = self.view.as_mut().and_then(|v| v.panel.as_mut())
            {
                p.material.release_textures();
            }
            if self.windows.open("browser")
                && let Some(p) = self.view.as_mut().and_then(|v| v.panel.as_mut())
                && !p.browser.open
            {
                p.browser.release_textures();
            }
        }
        let specs = self.windows.api.snapshot();
        self.windows.live.retain(|k, _| specs.contains_key(k));
        for s in specs.values() {
            if !(s.visible)(self) {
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
            return Ok(());
        };
        let Some(&spec) = self.windows.api.snapshot().get(key) else {
            return Ok(());
        };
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
        result.map(|_| ())
    }
}
#[test]
fn panels_follow_cordis_lifetime() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = Context::new();
    macro_rules! mount {
        ($p:expr) => {
            rt.block_on(ctx.spawn(cordis::PreparedPlugin::from_input($p, ())))
                .map_err(|e| anyhow::anyhow!("{e}"))?
        };
    }
    let _host = mount!(HostPlugin);
    let api = ctx.try_service::<Panels>()?;
    assert!(api.snapshot().is_empty());
    let first = mount!(Builtins);
    let pinned = api.snapshot();
    assert_eq!(pinned.len(), 8);
    assert!(api.register(&ctx, pinned["tree"]).is_err());
    rt.block_on(first.dispose())?;
    assert!(api.snapshot().is_empty());
    assert_eq!(pinned.len(), 8);
    let second = mount!(Builtins);
    assert_eq!(api.snapshot().len(), 8);
    rt.block_on(second.dispose())?;
    Ok(())
}
