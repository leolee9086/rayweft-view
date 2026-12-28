//! 材质文件从面板和拖放进入同一个事件线程提交点。
use crate::{App, MaterialEdit, files::Lane, window_group::InstanceTitle};
use anyhow::{Context, Result, ensure};
use rayweft_view::materials::FileIntent;

impl App {
    pub(crate) fn file_error(&mut self, message: String) {
        eprintln!("{message}");
        if let Some(window) = &self.window {
            window.set_instance_title(&message);
            window.request_redraw();
        }
    }

    pub(crate) fn material_error(&mut self, err: anyhow::Error) {
        let msg = format!("{err:#}");
        self.file_error(msg.clone());
        if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
            panel.material.status = None;
            panel.material.error = Some(msg);
        }
        self.windows.refresh("material");
    }

    pub(crate) fn apply_material_edit(&mut self, id: u64, cmd: MaterialEdit) -> Result<()> {
        let model = self.active.as_mut().context("等待模型")?;
        ensure!(model.id == id && !self.loading, "文档已切换");
        let view = self.view.as_mut().context("等待视口")?;
        let bridge = self.materials.bridge.as_ref().context("材质服务未启用")?;
        let trace = view.trace.as_mut().context("请等待光追材质就绪")?;
        bridge.execute(id, &mut model._document.world, trace, cmd)?;
        view.invalidate();
        view.window.request_redraw();
        self.windows.refresh("material");
        Ok(())
    }

    /// 原生工具窗和 Cordis 外部调用共用相同的错误归属。导出不写入材质编辑错误。
    pub(crate) fn receive_material(&mut self, id: u64, cmd: MaterialEdit) {
        #[cfg(windows)]
        let export = cmd.is_export();
        if let Err(e) = self.material_command(id, cmd) {
            #[cfg(windows)]
            if export {
                self.asset_receipt(false, Err(e));
                return;
            }
            self.material_error(e);
        }
    }

    pub(crate) fn material_command(&mut self, id: u64, cmd: MaterialEdit) -> Result<()> {
        if self.active.as_ref().is_none_or(|m| m.id != id) {
            return Ok(());
        }
        #[cfg(windows)]
        match cmd {
            _ if cmd.is_export() => return self.save_asset(cmd),
            MaterialEdit::LoadMaterial(i) => return self.pick_material(i, None),
            MaterialEdit::PickMap(i, k) => return self.pick_material(i, Some(k)),
            _ => {}
        }
        self.apply_material_edit(id, cmd)?;
        if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
            panel.material.error = None;
        }
        Ok(())
    }

    #[cfg(windows)]
    fn pick_material(&mut self, index: usize, channel: Option<usize>) -> Result<()> {
        use crate::save_dialog::Input;
        let catalog = self.importer.textures.clone();
        let input = if channel.is_some() {
            Input {
                label: "贴图",
                extensions: catalog.suffixes(),
            }
        } else {
            Input {
                label: "材质（USDZ 或 MaterialX）",
                extensions: vec!["usdz", "mtlx"],
            }
        };
        let intent = self.material_intent(index)?;
        self.choose_input(input, move |app, result| {
            let result = result.and_then(|choice| {
                let Some(path) = choice else { return Ok(()) };
                app.decode_material(intent, move || {
                    let textures = catalog.snapshot()?;
                    Ok(if let Some(k) = channel {
                        MaterialEdit::Map(index, k, textures.load(&path)?.pixels().clone())
                    } else {
                        MaterialEdit::Replace(
                            index,
                            Box::new(rayweft_view::archive::load_material_with(&path, &textures)?),
                        )
                    })
                })
            });
            if let Err(e) = result {
                app.material_read_error(index, e);
            }
        })
    }

    fn material_read_error(&mut self, index: usize, error: anyhow::Error) {
        let err = error.context(format!("材质行 {} 载入失败", index + 1));
        if self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .is_some_and(|p| p.material.selected == index)
        {
            self.material_error(err);
        } else {
            self.file_error(format!("{err:#}"));
        }
    }

    fn material_intent(&self, index: usize) -> Result<FileIntent> {
        ensure!(!self.loading, "等待场景就绪");
        let model = self.active.as_ref().context("等待文档")?;
        FileIntent::new(&model._document.world, index)
    }

    pub(crate) fn drop_albedo(
        &mut self,
        plugin: std::sync::Arc<rayweft_albedo_drop::ImageDrop>,
        index: usize,
        path: std::path::PathBuf,
    ) -> Result<()> {
        let id = self.active.as_ref().context("等待文档")?.id;
        let catalog = self.importer.textures.clone();
        self.decode_material(self.material_intent(index)?, move || {
            plugin.decode(id, index, &path, |path| {
                Ok(catalog.snapshot()?.load(path)?.pixels().clone())
            })
        })
    }

    fn decode_material(
        &mut self,
        intent: FileIntent,
        decode: impl FnOnce() -> Result<MaterialEdit> + Send + 'static,
    ) -> Result<()> {
        let queue = self.document_queue();
        let model = self.active.as_mut().context("等待文档")?;
        let status = &self.status;
        intent.submit(&mut model._document.world, || {
            let task = status.begin("载入材质与贴图");
            let intent = intent.clone();
            queue.dispatch(Lane::Read, decode, move |app, result| {
                drop(task);
                let Some(model) = app
                    .active
                    .as_ref()
                    .filter(|m| intent.current(&m._document.world))
                else {
                    return;
                };
                let id = model.id;
                match result.and_then(|cmd| app.apply_material_edit(id, cmd)) {
                    Ok(()) => {
                        if let Some(p) = app.view.as_mut().and_then(|v| v.panel.as_mut())
                            && p.material.selected == intent.row()
                        {
                            p.material.error = None;
                        }
                        if let Some(v) = &app.view {
                            v.window.set_instance_title("材质已更新");
                        }
                    }
                    Err(e) => app.material_read_error(intent.row(), e),
                }
            })
        })
    }
}
