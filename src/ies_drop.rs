//! 配光解析不占用事件线程。导入完成按文档代次提交，不能写入后来打开的场景。
use super::{App, Message, window_group::InstanceTitle};
use anyhow::{Context, Result, ensure};
use glam::Vec3;
use rayweft_view::light_rig::Photometry;
use std::path::PathBuf;
impl App {
    pub fn drop_ies(&mut self, path: PathBuf) -> Result<()> {
        let m = self.active.as_mut().context("请先打开场景")?;
        ensure!(!self.loading, "正在切换文档");
        let document = m.id;
        let v = self.view.as_ref().context("等待窗口")?;
        let size = v.window.inner_size();
        let center = m.camera.eye() - m.camera.rotation() * Vec3::Z * m.camera.distance();
        let pixel =
            super::drop_position(&v.window, self.pointer.last).map(|(x, y)| [x as f32, y as f32]);
        let hit = if let Some(at) = pixel {
            self.picking.pixel(
                &mut m._document.world,
                m.camera,
                [size.width, size.height],
                at,
            )?
        } else {
            None
        };
        // 光度灯从上方照向落点；空白区域使用当前观察目标。
        let position = hit.map_or(center, |h| h.position) + Vec3::Y;
        let api = self.photometry.clone();
        let proxy = self.proxy.clone();
        let task = self.status.begin("读取 IES 配光");
        std::thread::Builder::new()
            .name("ies-load".into())
            .spawn(move || {
                let profile = api.load(&path);
                drop(task);
                let _ = proxy.send_event(Message::Execute(Box::new(move |app| {
                    if app.active.as_ref().is_none_or(|m| m.id != document) {
                        return;
                    }
                    if let Err(e) =
                        profile.and_then(|p| app.insert_ies(document, path, p, position))
                        && let Some(w) = &app.window
                    {
                        w.set_instance_title(&format!("IES 导入失败：{e:#}"));
                    }
                })));
            })?;
        Ok(())
    }
    pub fn insert_ies(
        &mut self,
        document: u64,
        path: PathBuf,
        profile: Photometry,
        position: Vec3,
    ) -> Result<serde_json::Value> {
        let model = self.active.as_mut().context("请先打开场景")?;
        ensure!(model.id == document && !self.loading, "文档已切换");
        let v = self.view.as_mut().context("等待窗口")?;
        let w = &mut model._document.world;
        ensure!(
            v.shot.is_none() && !w.contains_resource::<crate::gizmos::Gesture>(),
            "请先结束出图或拖动"
        );
        let name = path
            .file_name()
            .context("缺少配光文件名")?
            .to_string_lossy()
            .into_owned();
        let id = self.photometry.spawn(w, profile, name, position)?;
        let mut rebuilt = false;
        let mut warning = None;
        let bound = if let Some(t) = v.trace.as_mut().or(v.detached.as_mut()) {
            rebuilt = match t.attach_photometry(w) {
                Ok(b) => b,
                Err(e) => {
                    w.despawn(id);
                    return Err(e);
                }
            };
            if rebuilt && let Err(e) = rayweft_view::materials::rebind(w, t) {
                warning = Some(format!("灯具已添加，材质恢复失败：{e:#}"));
            }
            true
        } else {
            false
        };
        v.invalidate();
        self.windows.refresh("material");
        self.select_node(id)?;
        if let Some(msg) = &warning
            && let Some(window) = &self.window
        {
            window.set_instance_title(msg);
        }
        Ok(
            serde_json::json!({"document":document,"entity":id.to_bits().to_string(),"position":position.to_array(),"bound":bound,"rebuilt":rebuilt,"warning":warning}),
        )
    }
}
