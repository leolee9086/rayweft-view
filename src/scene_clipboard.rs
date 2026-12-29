//! 只有按键、冻结 Arc 和提交实体留在事件线程。系统剪贴板与大数组在文件工作线程间交接。
mod windows;

use crate::{
    App, Message,
    files::Lane,
    input::{Binding, CTRL, Trigger, key},
    selection_save::Target,
    window_group::InstanceTitle,
};
use anyhow::{Context as _, Result, ensure};
use rayweft_view::{
    native::transfer::{Prepared, Selection, Template},
    preview::Mesh,
};
use std::{sync::Arc, time::Instant};
use winit::{
    keyboard::KeyCode,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
};

pub(crate) fn register(ctx: &cordis::Context, bus: &Arc<cordis_commands::Commands>) -> Result<()> {
    let scene = crate::automation::navigation::SCENE;
    Binding::on(
        "复制选中",
        scene,
        Trigger::Press,
        [key(KeyCode::KeyC).with(CTRL)],
        |app: &mut App, _| app.copy_scene(),
    )
    .mount_local_only(
        ctx,
        bus,
        "selection_copy",
        "复制物体、组合与灯光到系统剪贴板",
    )?;
    Binding::on(
        "粘贴选中",
        scene,
        Trigger::Press,
        [key(KeyCode::KeyV).with(CTRL)],
        |app: &mut App, _| app.paste_scene(),
    )
    .mount_local_only(ctx, bus, "selection_paste", "在原位置粘贴光纬选区")?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Clipboard {
    cache: Option<Cache>,
    /// 解码期间排队的 Ctrl+V 仍按次粘贴，每次单独撤销。
    waiting: usize,
}

impl Clipboard {
    pub fn clear_cache(&mut self) {
        self.cache = None;
    }
}

struct Cache {
    sequence: u32,
    template: Template,
    mesh: Option<(usize, u64)>,
}

fn read_batch(previous: Option<u32>) -> Result<(u32, Option<Prepared>)> {
    let sequence = windows::wait_for_copy()?;
    if sequence != 0 && previous == Some(sequence) {
        return Ok((sequence, None));
    }
    let bytes = windows::read()?.context("剪贴板里没有光纬对象")?;
    ensure!(sequence == windows::sequence(), "剪贴板已改变，请重新粘贴");
    Ok((sequence, Some(Prepared::decode(&bytes)?)))
}

impl App {
    fn clipboard_error(&self, err: anyhow::Error) {
        eprintln!("场景剪贴板：{err:#}");
        if let Some(window) = &self.window {
            window.set_instance_title(&format!("场景剪贴板 · {err:#}"));
            window.request_redraw();
        }
    }

    fn copy_scene(&mut self) -> Result<()> {
        let started = Instant::now();
        let target = self.selection_target(Target::Current, false)?;
        let window = self.window.as_ref().context("等待窗口")?;
        let RawWindowHandle::Win32(raw) = window.window_handle()?.as_raw() else {
            anyhow::bail!("窗口不支持系统剪贴板")
        };
        let handle = raw.hwnd.get();
        let writing = windows::Writing::begin()?;
        let scene = Selection::capture(
            &mut self.active.as_mut().context("等待模型")?._document,
            &target.roots,
        )?;
        let frozen = started.elapsed();
        let task = self.status.begin("复制选区");
        let proxy = self.proxy.clone();
        self.files.dispatch(
            Lane::Write,
            move || {
                let _task = task;
                let bytes = scene.encode()?;
                windows::publish(writing, handle, &bytes)?;
                println!(
                    "scene_copy bytes={} freeze={frozen:?} total={:?}",
                    bytes.len(),
                    started.elapsed()
                );
                Ok(())
            },
            move |result| {
                let _ = proxy.send_event(Message::Execute(Box::new(move |app| {
                    if let Err(e) = result {
                        app.clipboard_error(e);
                    }
                    if let Some(w) = &app.window {
                        w.request_redraw();
                    }
                })));
            },
        )
    }

    fn can_paste(&self) -> Result<()> {
        ensure!(!self.loading && self.remaining == 0, "请等待场景载入");
        let view = self.view.as_ref().context("等待视口")?;
        ensure!(
            view.shot.is_none() && !view.session.held(),
            "请结束出图再粘贴"
        );
        if let Some(m) = &self.active {
            crate::transform_panel::ensure_selectable(
                view.panel.as_ref().map(|p| &p.transform),
                &m._document.world,
            )?;
        }
        Ok(())
    }

    fn paste_scene(&mut self) -> Result<()> {
        self.can_paste()?;
        if self.clipboard.waiting > 0 {
            self.clipboard.waiting += 1;
            return Ok(());
        }
        let generation = self.generation;
        let previous = self.clipboard.cache.as_ref().map(|c| c.sequence);
        let started = Instant::now();
        let proxy = self.proxy.clone();
        let task = self.status.begin("粘贴选区");
        self.files.dispatch(
            Lane::Read,
            move || {
                let _task = task;
                read_batch(previous)
            },
            move |result| {
                let _ = proxy.send_event(Message::Execute(Box::new(move |app| {
                    let count = std::mem::take(&mut app.clipboard.waiting);
                    if app.generation != generation {
                        return;
                    }
                    if let Err(err) = app.apply_pastes(result, count, started) {
                        app.clipboard_error(err);
                    }
                })));
            },
        )?;
        self.clipboard.waiting = 1;
        Ok(())
    }

    fn apply_pastes(
        &mut self,
        result: Result<(u32, Option<Prepared>)>,
        count: usize,
        started: Instant,
    ) -> Result<()> {
        let ready = started.elapsed();
        let (sequence, batch) = result?;
        self.can_paste()?;
        let reused = batch.is_none();
        match batch {
            Some(batch) => self.install_paste(sequence, batch)?,
            None => self.repeat_paste()?,
        }
        for _ in 1..count {
            self.repeat_paste()?;
        }
        println!(
            "scene_paste reused={reused} count={count} prepare={ready:?} total={:?}",
            started.elapsed()
        );
        Ok(())
    }

    fn install_paste(&mut self, sequence: u32, mut batch: Prepared) -> Result<()> {
        let view = self.view.as_mut().context("等待视口")?;
        let raster = batch.raster.take();
        let mut mesh = raster
            .as_ref()
            .map(|data| view.prepare_paste(data, &batch.document))
            .transpose()?;
        let append = self.active.is_some();
        let template = if let Some(model) = &mut self.active {
            let native = model.native.is_some();
            let (template, map) = batch.append_to(&mut model._document, |w, ids| {
                if mesh.is_none() {
                    view.sync_branch(w, ids, true, native)?;
                }
                Ok(())
            })?;
            if let (Some(mesh), Some(data)) = (&mut mesh, &raster) {
                mesh.rekey(&map);
                model.min = model.min.min(data.min);
                model.max = model.max.max(data.max);
            }
            template
        } else {
            let data = raster.as_ref().context("粘贴纯灯光前，请先打开一个场景")?;
            let (mut document, t) = batch.into_document()?;
            let native = document.native_snapshot();
            self.generation += 1;
            self.open_document(
                document,
                native,
                "剪贴板选区".into(),
                data.min,
                data.max,
                data.triangles,
            )?;
            t
        };
        let triangles = raster.as_ref().map_or(0, |r| r.triangles);
        let index = self.finish_paste(mesh, triangles, append);
        self.clipboard.cache = Some(Cache {
            sequence,
            template,
            mesh: index.map(|i| (i, triangles)),
        });
        Ok(())
    }

    fn repeat_paste(&mut self) -> Result<()> {
        let cache = self.clipboard.cache.as_ref().context("剪贴板缓存已失效")?;
        let view = self.view.as_mut().context("等待视口")?;
        let model = self.active.as_mut().context("等待文档")?;
        let mut mesh = cache.mesh.map(|(i, _)| view.pasted_mesh(i)).transpose()?;
        let native = model.native.is_some();
        let map = cache.template.repeat(&mut model._document, |w, ids| {
            if mesh.is_none() {
                view.sync_branch(w, ids, true, native)?;
            }
            Ok(())
        })?;
        if let Some(m) = &mut mesh {
            m.rekey(&map);
        }
        self.finish_paste(mesh, cache.mesh.map_or(0, |(_, n)| n), true);
        Ok(())
    }

    fn finish_paste(&mut self, mesh: Option<Mesh>, triangles: u64, append: bool) -> Option<usize> {
        let view = self.view.as_mut().unwrap();
        let index = if let Some(mesh) = mesh {
            if append {
                let m = self.active.as_mut().unwrap();
                m.triangles += triangles;
                m.title = format!(
                    "{} · {} triangles — Rayweft View",
                    m.path.file_name().unwrap_or_default().to_string_lossy(),
                    m.triangles
                );
                m.native = m._document.native_snapshot();
                self.generation += 1;
                m.render = self.generation;
            }
            view.install_mesh(mesh, append);
            let index = view.mesh_count() - 1;
            self.restart_trace();
            Some(index)
        } else {
            view.invalidate();
            view.window.request_redraw();
            None
        };
        self.sync_tree();
        self.windows.refresh("material");
        index
    }
}
