//! 悬停仅查询几何；松手后才允许文件服务读取和解码图案。
use super::*;
use crate::{App, Message, drop_position, window_group::InstanceTitle};
use rayweft_view::clipping::section::{CheckedPat, PatReview};
use winit::event::WindowEvent;

fn escape(event: &WindowEvent) -> bool {
    matches!(event, WindowEvent::KeyboardInput { event: key, .. }
        if key.state.is_pressed() && !key.repeat && key.logical_key == winit::keyboard::NamedKey::Escape)
}

impl App {
    fn section_hint(&mut self, message: String) {
        if let Some(v) = &mut self.view
            && let Some(p) = &mut v.panel
            && p.section.hint(message)
        {
            v.window.request_redraw();
        }
    }

    fn finish_section(&mut self, message: String) {
        if !message.is_empty()
            && let Some(w) = &self.window
        {
            w.set_instance_title(&message);
        }
        let overlay = self
            .view
            .as_mut()
            .and_then(|v| v.panel.as_mut())
            .map(|p| &mut p.section);
        if self.section.finish(overlay, message)
            && let Some(v) = &self.view
        {
            v.window.request_redraw();
        }
    }

    fn section_view(&self) -> Result<View> {
        let m = self.active.as_ref().context("请先打开带剖面的场景")?;
        let v = self.view.as_ref().context("视口尚未就绪")?;
        ensure!(
            !self.loading
                && self.pending.is_none()
                && self.remaining == 0
                && self.imports.preview.is_none(),
            "请等待模型加载完成"
        );
        ensure!(
            v.editable_view(&m._document.world, m.camera),
            "请先回到当前模型的交互预览"
        );
        ensure!(
            !v.panel.as_ref().is_some_and(|p| p.prompt.is_some()
                || p.transform.grabbing()
                || p.material.picking),
            "请先完成当前操作"
        );
        ensure!(
            self.transforms.editing_idle(&m._document.world),
            "请先结束拖动或动画预览"
        );
        if let Some(d) = &self.section.drag {
            ensure!(m.id == d.document, "已切换场景，请重新拖入图案");
            ensure!(
                self.section
                    .owns_panel(v.panel.as_ref().map(|p| &p.section)),
                "截面投放面板已关闭或重建"
            );
        }
        let s = v.window.inner_size();
        Ok(View {
            camera: m.camera,
            size: [s.width, s.height],
        })
    }

    fn section_sample(&self, view: View, at: Option<[f32; 2]>) -> Result<Sample> {
        let v = self.view.as_ref().context("视口尚未就绪")?;
        let pixel = at
            .or_else(|| drop_position(&v.window, self.pointer.last).map(|(x, y)| [x, y]))
            .context("无法取得拖放位置")?;
        ensure!(
            !v.panel
                .as_ref()
                .is_some_and(|p| over_panel(&p.egui_context(), pixel)),
            "请移到面板外的截面"
        );
        Ok(Sample { view, pixel })
    }

    fn begin_section(&mut self, path: &Path, source: Source) -> Result<()> {
        self.section_view()?;
        let m = self.active.as_mut().unwrap();
        let drag = Drag::new(m.id, path.to_owned(), source, &mut m._document)?;
        let v = self.view.as_mut().unwrap();
        if v.panel.is_none() {
            v.toggle_panel(true);
            v.panel.as_mut().unwrap().open = false;
        }
        self.section
            .begin(drag, &mut v.panel.as_mut().unwrap().section);
        self.section_hint("正在定位剖面…".into());
        Ok(())
    }

    fn release_section(&mut self, path: &Path, source: Source) -> Result<()> {
        if self.section.drag.is_none() {
            self.begin_section(path, source)?;
        }
        let sample = self.section_sample(self.section_view()?, None)?;
        let drag = self.section.drag.as_mut().unwrap();
        let moved = drag.last != Some(sample) || drag.preview.is_none();
        drag.release(sample);
        let v = self.view.as_mut().unwrap();
        let overlay = &mut v.panel.as_mut().unwrap().section;
        if matches!(source, Source::Image(_)) {
            overlay.picture.armed = false;
        }
        if moved {
            overlay.texture = None;
        }
        overlay.processing("正在核对落点并读取截面填充");
        v.window.request_redraw();
        self.query_section(sample);
        Ok(())
    }

    /// 已消费的文件不能再交给普通模型或材质入口；等待期间允许 Esc 撤回。
    pub(crate) fn section_event(&mut self, event: &WindowEvent) -> bool {
        // 列表的 Esc 仍交给 egui。非模态的文件读取与编译只认取消键，不拦截导航。
        if self.section.drag.as_ref().is_some_and(Drag::processing)
            && escape(event)
            && self
                .view
                .as_ref()
                .and_then(|v| v.panel.as_ref())
                .is_some_and(|p| {
                    p.prompt.is_none() && !p.transform.grabbing() && !p.material.picking
                })
        {
            self.finish_section(String::new());
            return true;
        }
        let width = self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .and_then(|p| p.section.picture.width());
        let action = match event {
            WindowEvent::HoveredFile(path) => self.section.hover(path, width),
            WindowEvent::HoveredFileCancelled => self.section.cancel_hover(),
            WindowEvent::DroppedFile(path) => self.section.dropped(path, width),
            _ => return false,
        };
        let result = match action {
            FileAction::Pass => return false,
            FileAction::Consume => return true,
            FileAction::Busy => {
                if let Some(w) = &self.window {
                    w.set_instance_title("请先完成当前截面投放或按 Esc 取消");
                }
                return true;
            }
            FileAction::Multiple { consume } => {
                self.finish_section("一次只能拖入一个截面填充文件".into());
                return consume;
            }
            FileAction::Cancel => {
                self.finish_section(String::new());
                return true;
            }
            FileAction::Changed => Err(anyhow::anyhow!("拖入文件已变化，请重新拖入")),
            FileAction::Begin(path, source) => self.begin_section(path, source),
            FileAction::Release(path, source) => self.release_section(path, source),
        };
        if let Err(e) = result {
            self.finish_section(format!("剖面图案：{e:#}"));
        }
        true
    }

    /// 在 egui 处理完面板事件后、导航按键开始捕获前调用。只消费视口内的落笔。
    pub(crate) fn section_brush(&mut self, event: &WindowEvent) -> Result<bool> {
        use winit::event::{ElementState::Pressed, MouseButton};
        let Some(v) = self.view.as_mut() else {
            return Ok(false);
        };
        let Some(p) = v.panel.as_mut().filter(|p| p.section.painting()) else {
            return Ok(false);
        };
        if escape(event)
            || matches!(
                event,
                WindowEvent::MouseInput {
                    state: Pressed,
                    button: MouseButton::Right,
                    ..
                }
            )
        {
            p.section.cancel_brush();
            v.window.request_redraw();
            return Ok(true);
        }
        if !matches!(
            event,
            WindowEvent::MouseInput {
                state: Pressed,
                button: MouseButton::Left,
                ..
            }
        ) {
            return Ok(false);
        }
        if p.section.pending.is_some() {
            return Ok(true);
        }
        let Some(pos) = self.pointer.last else {
            return Ok(true);
        };
        let pixel = [pos.x as f32, pos.y as f32];
        if over_panel(&p.egui_context(), pixel) {
            return Ok(false);
        }
        if p.section.adjust {
            let sample = Sample {
                view: self.section_view()?,
                pixel,
            };
            let m = self.active.as_mut().unwrap();
            let mut drag = Drag::from_input(m.id, None, &mut m._document)?;
            drag.release(sample);
            let v = self.view.as_mut().unwrap();
            let overlay = &mut v.panel.as_mut().unwrap().section;
            self.section.begin(drag, overlay);
            overlay.processing("正在定位 PAT");
            v.window.request_redraw();
            self.query_section(sample);
            return Ok(true);
        }
        let row = p.material.selected;
        let brush = p.section.brush.context("请先选择截面材质工具")?;
        let view = self.section_view()?;
        let m = self.active.as_mut().unwrap();
        let document = m.id;
        let slot = m._document.material_slot(row)?;
        let mut scene = m._document.drop_scene()?;
        let ticket = self.section.brush_ticket()?;
        let v = self.view.as_mut().unwrap();
        v.panel.as_mut().unwrap().section.pending = Some(ticket);
        v.window.request_redraw();
        let proxy = self.proxy.clone();
        rayon::spawn(move || {
            let hit = scene.pick(view.camera, view.size, pixel);
            let _ = proxy.send_event(Message::Execute(Box::new(move |app| {
                let Some(p) = app.view.as_mut().and_then(|v| v.panel.as_mut()) else {
                    return;
                };
                if p.section.pending != Some(ticket) {
                    return;
                }
                p.section.pending = None;
                let result = (|| -> Result<bool> {
                    ensure!(app.section_view()? == view, "机位或画幅已改变，请重新选取");
                    let model = app
                        .active
                        .as_mut()
                        .filter(|m| m.id == document)
                        .context("场景已切换")?;
                    brush.apply(hit?, scene, &mut model._document, slot)
                })();
                let v = app.view.as_mut().unwrap();
                let message = match result {
                    Ok(changed) => {
                        v.panel.as_mut().unwrap().section.cancel_brush();
                        if changed {
                            v.invalidate();
                            "截面材质已应用 · 可撤销".to_owned()
                        } else {
                            "已在使用该材质".to_owned()
                        }
                    }
                    Err(e) => format!("截面材质：{e:#}"),
                };
                v.window.request_redraw();
                app.finish_section(message);
            })));
        });
        Ok(true)
    }

    fn query_section(&mut self, sample: Sample) {
        let Some(drag) = self.section.drag.as_mut() else {
            return;
        };
        let Some(work) = drag.start(sample) else {
            return;
        };
        let generation = self.section.generation;
        if matches!(drag.stage, Stage::Released(_)) {
            if let Err(e) = self.section_read(move || Ok(work()), Self::receive_section) {
                self.finish_section(format!("无法载入剖面图案：{e:#}"));
            }
        } else {
            // 悬停不读文件，不占用普通读槽。
            let proxy = self.proxy.clone();
            rayon::spawn(move || {
                let reply = work();
                let _ = proxy.send_event(Message::Execute(Box::new(move |app| {
                    app.section_reply(generation, Ok(reply), Self::receive_section);
                })));
            });
        }
    }

    /// 读取和按名称编译共用文档队列。文档没换时也要核对本次手势；
    /// 旧操作即使失败，也不能关闭新操作的面板。
    fn section_read<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        receive: fn(&mut Self, T) -> Result<()>,
    ) -> Result<()> {
        let generation = self.section.generation;
        self.file_work(crate::files::Lane::Read, work, move |app, result| {
            app.section_reply(generation, result, receive);
        })
    }

    fn section_reply<T>(
        &mut self,
        generation: u64,
        result: Result<T>,
        receive: fn(&mut Self, T) -> Result<()>,
    ) {
        if self.section.accepts(generation)
            && let Err(e) = result.and_then(|value| receive(self, value))
        {
            self.finish_section(format!("剖面图案：{e:#}"));
        }
    }

    fn receive_section(&mut self, reply: Reply) -> Result<()> {
        let view = self.section_view()?;
        ensure!(
            reply
                .scene
                .current(&mut self.active.as_mut().unwrap()._document),
            "剖面已变化，请重新拖入图案"
        );
        let at = match self.section.drag.as_ref().unwrap().stage {
            Stage::Released(end) => Some(end.pixel),
            _ => None,
        };
        let current = self.section_sample(view, at);
        let drag = self.section.drag.as_mut().unwrap();
        match drag.receive(reply, current)? {
            // 连续移动时也受唤醒间隔限制；松手则不再等下次定时器。
            Update::Retry(next) => {
                if drag.waiting() {
                    self.query_section(next);
                } else {
                    self.section_hint("正在定位剖面…".into());
                }
            }
            Update::Hint(text) => self.section_hint(text),
            Update::Apply(pattern) => self.apply_section(pattern)?,
            Update::Adjust => self.prepare_pat(None)?,
            Update::Show | Update::Choose => {
                let v = self.view.as_mut().unwrap();
                let p = v.panel.as_mut().context("交互面板已关闭")?;
                let mut changed = p
                    .section
                    .show(&p.egui_context(), drag.preview.as_ref().unwrap());
                if let Stage::Choose(lib) = &drag.stage {
                    p.section.names = lib.names.clone();
                    self.input.interrupt();
                    self.clock.tick(false);
                    self.pointer = Default::default();
                    changed = true;
                }
                if changed {
                    v.window.request_redraw();
                }
            }
        }
        Ok(())
    }

    fn choose_section(&mut self, index: usize) -> Result<()> {
        let work = self
            .section
            .drag
            .as_mut()
            .context("已取消图案放置")?
            .choose(index)?;
        self.section_read(work, Self::apply_section)?;
        let v = self.view.as_mut().unwrap();
        v.panel
            .as_mut()
            .unwrap()
            .section
            .processing("正在准备截面图案");
        v.window.request_redraw();
        Ok(())
    }

    fn prepare_pat(&mut self, input: Option<Arc<Pattern>>) -> Result<()> {
        let view = self.section_view()?;
        let drag = self.section.drag.as_mut().context("已取消图案放置")?;
        let adjust = input.is_none();
        let v = self.view.as_mut().unwrap();
        let panel = v.panel.as_mut().unwrap();
        panel.section.show(
            &panel.egui_context(),
            drag.preview.as_ref().context("没有选中截面")?,
        );
        let edit = drag.prepare_pat(&mut self.active.as_mut().unwrap()._document, view, input)?;
        if adjust {
            return self.pat_dialog(ScaleDialog::adjust(edit));
        }
        panel.section.processing("正在检查图案密度");
        v.window.request_redraw();
        self.section_read(
            move || edit.review(),
            |app, review| match review {
                PatReview::Ready(done) => app.commit_pat(done),
                PatReview::Manual(edit) => app.pat_dialog(ScaleDialog::adjustment(edit, true)),
                PatReview::Ask {
                    suggested,
                    original,
                } => app.pat_dialog(ScaleDialog::dense(suggested, original)),
            },
        )
    }

    fn pat_view(&self) -> Result<()> {
        let view = self.section_view()?;
        ensure!(
            self.section
                .drag
                .as_ref()
                .and_then(|d| d.last)
                .is_some_and(|s| s.view == view),
            "机位或画幅已改变，请重新选取"
        );
        Ok(())
    }

    fn pat_dialog(&mut self, dialog: ScaleDialog) -> Result<()> {
        self.pat_view()?;
        self.section.drag.as_mut().unwrap().stage = Stage::Scale;
        let v = self.view.as_mut().unwrap();
        v.panel.as_mut().unwrap().section.scale = Some(dialog);
        self.input.interrupt();
        self.clock.tick(false);
        self.pointer = Default::default();
        v.window.request_redraw();
        Ok(())
    }

    fn scale_action(&mut self, action: ScaleAction) -> Result<()> {
        match action {
            ScaleAction::Cancel => self.finish_section(String::new()),
            ScaleAction::Apply(done) => self.commit_pat(done)?,
            ScaleAction::Check(edit, unit) => {
                self.section.drag.as_mut().unwrap().stage = Stage::Compiling;
                let v = self.view.as_mut().unwrap();
                v.panel
                    .as_mut()
                    .unwrap()
                    .section
                    .processing("正在检查新比例");
                v.window.request_redraw();
                self.section_read(move || edit.check(unit), Self::commit_pat)?;
            }
        }
        Ok(())
    }

    fn commit_pat(&mut self, done: CheckedPat) -> Result<()> {
        self.pat_view()?;
        let label = format!(
            "「{}」· {:.5} 毫米／单位",
            done.pattern().name(),
            done.pattern().unit_m() * 1000.
        );
        let changed = done.apply(&mut self.active.as_mut().unwrap()._document)?;
        if changed {
            self.view.as_mut().unwrap().invalidate();
        }
        self.finish_section(format!("{label} · 可用“PAT 比例”继续调整"));
        Ok(())
    }

    fn apply_section(&mut self, pattern: Arc<Pattern>) -> Result<()> {
        if pattern.image_size().is_none() {
            return self.prepare_pat(Some(pattern));
        }
        let view = self.section_view()?;
        let drag = self.section.drag.take().context("已取消图案放置")?;
        let message = drag.apply(&mut self.active.as_mut().unwrap()._document, view, pattern)?;
        self.view.as_mut().unwrap().invalidate();
        self.finish_section(message);
        Ok(())
    }

    /// OLE 拖入不保证发出 CursorMoved。只在悬停时唤醒；松手后，
    /// 位置只取自 Released，等待回执或 egui 确认，不再轮询鼠标。
    pub(crate) fn section_tick(&mut self, now: Instant) -> Option<Instant> {
        if self.section.notice_until.is_some_and(|until| until <= now) {
            self.finish_section(String::new());
        }
        let Some(drag) = &self.section.drag else {
            return self.section.notice_until;
        };
        if !drag.waiting() && now < drag.wake {
            return Some(drag.wake);
        }
        let view = match self.section_view() {
            Ok(view) => view,
            Err(e) => {
                self.finish_section(format!("剖面图案：{e:#}"));
                return self.section.notice_until;
            }
        };
        if drag.waiting() {
            if drag.last.is_some_and(|s| s.view != view) {
                self.finish_section("机位或画幅已改变，请重新拖入图案".into());
                return self.section.notice_until;
            }
            // section_view 已验证面板仍属于本次投放。
            let overlay = &mut self.view.as_mut().unwrap().panel.as_mut().unwrap().section;
            if let Some(action) = overlay.scale.as_mut().and_then(|s| s.action.take()) {
                if let Err(e) = self.scale_action(action) {
                    self.finish_section(format!("剖面图案：{e:#}"));
                }
                return self.section.notice_until;
            }
            match overlay.selected.take() {
                Some(Some(index)) => {
                    if let Err(e) = self.choose_section(index) {
                        self.finish_section(format!("剖面图案：{e:#}"));
                    }
                }
                Some(None) => self.finish_section(String::new()),
                None => {}
            }
            return self.section.notice_until;
        }
        let wake = now + Duration::from_millis(30);
        let drag = self.section.drag.as_mut().unwrap();
        drag.wake = wake;
        if let Some(scene) = &drag.scene
            && !scene.current(&mut self.active.as_mut().unwrap()._document)
        {
            self.finish_section("剖面已变化，请重新拖入图案".into());
            return self.section.notice_until;
        }
        match self.section_sample(view, None) {
            Ok(sample) => self.query_section(sample),
            Err(e) => {
                self.section.drag.as_mut().unwrap().last = None;
                self.section_hint(e.to_string());
            }
        }
        Some(wake)
    }
}
