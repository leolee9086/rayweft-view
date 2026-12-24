//! 窗口只在提交阶段接触光追；临时失去渲染设备或重新建场不算新的灯光操作。
use super::{Action, Browser, Phase, Reply, Request};
use crate::{App, Message, window_group::InstanceTitle};
use anyhow::{Context as _, Result};
use rayweft_view::environment::{Lighting, Panorama};
use std::path::PathBuf;
use winit::event::WindowEvent;

/// 先按全景类型分流，不能落入后面的材质命中、模型定位和导入队列。
pub(crate) fn dropped(event: &WindowEvent) -> Option<&std::path::Path> {
    match event {
        WindowEvent::DroppedFile(path) if Panorama::accepts(path) => Some(path),
        _ => None,
    }
}

impl Browser {
    /// 恢复旧灯光只对那次已配置的请求补记提交结果，不消费正在下载的新请求。
    pub(super) fn restored(&mut self, result: &Result<Phase>) {
        let Some(receipt) = self
            .history
            .iter_mut()
            .find(|r| Some(r.request) == self.current)
        else {
            return;
        };
        match result {
            Ok(phase) => {
                receipt.state = *phase;
                receipt.error = None;
            }
            Err(e) => {
                receipt.state = Phase::Failed;
                receipt.error = Some(format!("{e:#}"));
            }
        }
    }
}

/// 单体模型暂时只能光栅显示时，撤销姿态会直接取回原来的光追世界。
/// 在这个世界也要提交新天球，否则恢复后会显示旧灯光。返回值描述提交，不表示已经出帧。
pub(super) fn submit_lighting(
    active: Option<&mut rayweft_view::trace::Trace>,
    detached: Option<&mut rayweft_view::trace::Trace>,
    world: &mut bevy_ecs::world::World,
    next: &Lighting,
    previous: Option<&Lighting>,
) -> Result<Phase> {
    let Some(trace) = active.or(detached) else {
        return Ok(Phase::Configured);
    };
    let mut apply = |lighting: &Lighting| -> Result<()> {
        if trace.environment(lighting)? {
            rayweft_view::materials::rebind(world, trace).context("恢复材质")?;
        }
        Ok(())
    };
    if let Err(error) = apply(next) {
        if let Some(previous) = previous {
            apply(previous)
                .with_context(|| format!("应用天球失败：{error:#}；恢复原天球也失败"))?;
        }
        return Err(error);
    }
    Ok(Phase::Applied)
}

impl App {
    pub(crate) fn sky_command(&mut self, action: Action) -> Result<cordis_commands::Output> {
        let changed = !matches!(action, Action::Status(_));
        let output = self.browser.command(action)?;
        if changed {
            self.dispatch_sky();
            self.windows.refresh("browser");
        }
        Ok(output)
    }
    pub(crate) fn dispatch_sky(&mut self) {
        for request in self.browser.take_requests() {
            let proxy = self.proxy.clone();
            let task = matches!(request, Request::Local { .. })
                .then(|| self.status.begin("解码 HDR 天球"));
            if let Err((id, e)) =
                request.dispatch(&self.files, self.catalog.clone(), move |id, result| {
                    drop(task);
                    let _ = proxy.send_event(Message::Browser(id, result));
                })
            {
                self.receive_sky(id, Err(e));
            }
        }
    }
    pub(crate) fn receive_sky(&mut self, id: u64, result: Result<Reply>) {
        if let Some(map) = self
            .browser
            .reply(self.windows.context("browser"), id, result)
        {
            let result = map.and_then(|map| self.commit_sky(Lighting::new(map)));
            match &result {
                Ok(_) => {
                    if let Some(view) = &mut self.view {
                        view.toggle_panel(true);
                    }
                }
                Err(e) => self.sky_error(e),
            }
            self.browser.finish(id, result);
        }
        self.windows.refresh("browser");
        self.dispatch_sky();
    }
    fn sky_error(&mut self, e: &anyhow::Error) {
        eprintln!("天球：{e:#}");
        if let Some(w) = &self.window {
            w.set_instance_title(&format!("天球：{e:#}"));
        }
    }
    pub(crate) fn open(&mut self, path: PathBuf) {
        if Panorama::accepts(&path) {
            self.open_sky(path);
        } else {
            self.enqueue(path, true);
        }
    }
    pub(crate) fn open_sky(&mut self, path: PathBuf) {
        self.browser.local(path);
        self.dispatch_sky();
        self.windows.refresh("browser");
    }
    pub(crate) fn set_lighting(&mut self, next: Lighting) {
        self.browser.supersede();
        self.restore_lighting(next);
    }
    pub(crate) fn restore_lighting(&mut self, next: Lighting) {
        let result = self.commit_sky(next);
        self.browser.restored(&result);
        if let Err(e) = result {
            self.sky_error(&e);
        }
        self.windows.refresh("browser");
    }
    fn commit_sky(&mut self, next: Lighting) -> Result<Phase> {
        let mut phase = Phase::Configured;
        if let (Some(view), Some(model)) = (&mut self.view, &mut self.active) {
            phase = submit_lighting(
                view.trace.as_deref_mut(),
                view.detached.as_deref_mut(),
                &mut model._document.world,
                &next,
                self.lighting.as_ref(),
            )?;
            if phase == Phase::Applied {
                view.invalidate();
            }
        }
        if let Some(w) = &self.window {
            if self.view.as_ref().is_some_and(|v| v.raster_only()) {
                w.set_instance_title("光栅预览 · 单体模型未绑定节点，光追出图已停用");
            } else {
                w.set_instance_title(&format!(
                    "Rayweft View · {} · {:.0}° · 照明亮度 {:+.1} 档 · Sun {:.1}",
                    next.map.name, next.yaw, next.ev, next.key
                ));
            }
        }
        self.lighting = Some(next);
        self.windows.refresh("environment");
        Ok(phase)
    }
}
