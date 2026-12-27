use super::*;
use crate::{MaterialEdit, input::Input};
use rayweft_material_api::MaterialService;
use winit::dpi::PhysicalPosition;
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Panel {
    open: bool,
    picking: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Pointer {
    x: u32,
    y: u32,
    sample: bool,
    #[serde(default)]
    paint: bool,
}

const BOTH: Scope = Scope::modes("吸管 / 油漆桶", &["material.sample", "material.paint"]);
const SAMPLE: Scope = Scope::modes("材质吸管", &["material.sample"]);
const PAINT: Scope = Scope::modes("油漆桶", &["material.paint"]);
const BUCKET: &str = "material_bucket";
const BRUSH: &str = "material_paint";
const CANCEL: &str = "material_cancel";
const PICK: &str = "material_pointer";
struct Bucket;
pub(crate) fn mode(input: &Input) -> &'static str {
    if input.states::<Bucket>().next().is_some() {
        "material.paint"
    } else {
        "material.sample"
    }
}
impl App {
    /// 工具窗关掉时保留选材；卸载时还要清掉尚未创建窗口的打开请求。
    pub(crate) fn sync_material_window(&mut self, mounted: bool) {
        let Some(v) = &mut self.view else { return };
        let Some(p) = &mut v.panel else { return };
        if !mounted && p.material.open {
            p.material.open = false;
            p.material.release_textures();
            v.window.request_redraw();
        } else if !p.material.open && self.windows.open(PANEL.key) {
            p.material.release_textures();
        }
    }

    pub(crate) fn material_at(
        &mut self,
        pos: PhysicalPosition<f64>,
        paint: bool,
    ) -> Result<Option<usize>> {
        let v = self.view.as_mut().context("等待窗口")?;
        let p = v.panel.as_mut().context("请打开材质面板")?;
        let m = self.active.as_mut().context("等待模型")?;
        ensure!(p.material.picking && !self.loading, "请先启用吸管");
        let hit = m
            .pick_surface(
                &self.picking,
                v.window.inner_size(),
                [pos.x as f32, pos.y as f32],
            )?
            .and_then(|surface| surface.material_row);
        self.windows.refresh("material");
        v.window.request_redraw();
        if !paint {
            p.material.sample(hit);
            return Ok(hit);
        }
        let Some(target) = hit else {
            p.material.sample(None);
            return Ok(None);
        };
        // 只替换命中的材质槽，不就地改写源材质，不改变其他槽。历史与导出复用面板的材质事务。
        let bridge = self.materials.bridge.as_ref().context("材质服务未启用")?;
        let layer = bridge.snapshot().context("材质尚未就绪")?;
        ensure!(
            layer.document == m.id && layer.enabled,
            "请先启用当前文档的材质覆盖"
        );
        let source = p.material.selected;
        let recipe = &layer
            .entries
            .get(source)
            .context("请选择要刷入的材质")?
            .recipe;
        let target_name = &layer.entries.get(target).context("目标材质不存在")?.name;
        if source != target {
            let document = m.id;
            self.apply_material_edit(
                document,
                MaterialEdit::Replace(target, Box::new(recipe.clone())),
            )?;
        }
        if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
            panel
                .material
                .painted(format!("目标材质槽：{target_name}（共享此槽的面同步变化）"));
        }
        Ok(Some(target))
    }
    pub(crate) fn material_controls(&mut self) {
        if let Some(p) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
            p.material.bucket =
                p.material.picking && self.input.states::<Bucket>().next().is_some();
            if p.material.picking && p.material.hint.is_empty() {
                p.material.hint = format!(
                    "{} 取材 · 按住 {} 涂刷 · {} 退出",
                    self.input.hint(PICK),
                    self.input.hint(BUCKET),
                    self.input.hint(CANCEL)
                );
                p.material.paint_hint = format!(
                    "{} 涂刷材质槽（共享面同步） · 松开 {} 恢复吸管",
                    self.input.hint(BRUSH),
                    self.input.hint(BUCKET)
                );
            }
        }
    }
}
// 注册项和按键共用检查器的 Cordis 生命周期。关闭窗口只释放界面资源，
// 卸载贡献者才撤回窗口入口，不影响当前文档上的材质覆盖或编辑历史。
const PANEL: crate::panel_host::Spec = crate::panel_host::Spec {
    key: "material",
    title: "材质调节",
    visible: |app| {
        app.view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .is_some_and(|p| p.material.open)
    },
    toggle: |app, open| {
        if let Some(p) = app.view.as_mut().and_then(|v| v.panel.as_mut()) {
            p.material.open = open;
            if !open {
                p.material.cancel();
            }
        }
    },
    show: |a, ui| {
        if let Some(v) = &mut a.view
            && let Some(p) = &mut v.panel
        {
            let before = p.material.picking;
            if let Some(client) = a.materials.panel.as_deref().filter(|_| v.trace.is_some()) {
                #[cfg(windows)]
                if let Some((id, edit)) = p.material.draw(ui, client, v.enabled) {
                    if edit.is_file_request() {
                        p.material_file = Some((id, edit));
                    } else {
                        p.material.submit(client, id, edit);
                    }
                }
                #[cfg(not(windows))]
                p.material.show(ui, client, v.enabled);
            } else {
                ui.label("当前场景尚无可用的材质绑定");
            }
            if before != p.material.picking || !p.material.open {
                v.window.request_redraw();
            }
        }
    },
};

pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    ctx.try_service::<crate::panel_host::Panels>()?
        .register(ctx, PANEL)?;
    Binding::state(
        "临时切换油漆桶",
        BOTH,
        Trigger::Hold,
        [key(K::ShiftLeft)],
        Bucket,
    )
    .mount_local_only(ctx, bus, BUCKET, "按住 Shift 临时切换，松开或失焦释放")?;
    Binding::on(
        "将当前材质涂到目标材质槽",
        PAINT,
        Trigger::Press,
        [mouse(M::Left)],
        |a: &mut App, _| {
            a.material_at(a.pointer.last.context("请指向模型表面")?, true)?;
            Ok(())
        },
    )
    .mount_local_only(
        ctx,
        bus,
        BRUSH,
        "依赖当前指针命中；按坐标涂刷用 material_pointer 的 paint",
    )?;
    host.bind(
        ctx,
        bus,
        CANCEL,
        Binding::on(
            "退出材质工具",
            BOTH,
            Trigger::Press,
            [key(K::Escape), mouse(M::Right)],
            |a: &mut App, _| {
                if let Some(p) = a.view.as_mut().and_then(|v| v.panel.as_mut()) {
                    p.material.cancel();
                }
                a.input.interrupt();
                a.windows.refresh("material");
                Ok(())
            },
        ),
        press_document,
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "material_panel",
        "打开或关闭材质检查器，设置吸管模式",
        move |p: Panel| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let view = app.view.as_mut().context("等待窗口")?;
                    let ui = view.panel.as_mut().context("等待面板")?;
                    ui.material.open = p.open;
                    ui.material.cancel();
                    ui.material.picking = p.open && p.picking;
                    view.window.request_redraw();
                    Ok(Output::Json(json!({"picking":ui.material.picking})))
                })
                .await
            }
        },
    )?;
    let h = host.clone();
    bus.register_with_binding(
        ctx,
        PICK,
        "按截图物理像素悬停、吸取或涂刷材质槽，不移动系统鼠标",
        Arc::new(Binding::on("吸取材质",SAMPLE,Trigger::Press,[mouse(M::Left)],|a:&mut App,_|{a.material_at(a.pointer.last.context("请指向模型表面")?,false)?;Ok(())})),
        move |p: Pointer| {
            let h = h.clone();
            async move {
                h.ask(move |app| {
                    let view = app.view.as_mut().context("等待窗口")?;
                    let ui = view.panel.as_mut().context("等待面板")?;
                    let size = view.window.inner_size();
                    ensure!(
                        p.x < size.width && p.y < size.height && ui.material.picking,
                        "必须在吸取状态且位于画面内"
                    );
                    let scale = view.window.scale_factor() as f32;
                    ui.hover(egui::pos2(p.x as f32 / scale, p.y as f32 / scale));
                    ensure!(!(p.sample && p.paint),"不能同时取样和涂刷");
                    view.window.request_redraw();
                    let target=if p.sample || p.paint {
                        app.material_at(winit::dpi::PhysicalPosition::new(p.x as f64,p.y as f64),p.paint)?
                    } else {None};
                    let ui=app.view.as_ref().unwrap().panel.as_ref().unwrap();
                    Ok(Output::Json(
                        json!({"picking":ui.material.picking,"selected":ui.material.selected,"target":target}),
                    ))
                })
                .await
            }
        },
    )
}
