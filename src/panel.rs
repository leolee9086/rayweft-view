//! 中文环境面板；场景截图仅含模型和天空，UI 在呈现前独立叠加。
use egui::{FontData, FontDefinitions, FontFamily, Slider};
mod sun;
mod theme;
use egui_wgpu::{Renderer, ScreenDescriptor};
use rayweft_ui::{Ramp, card, parameter};
use rayweft_view::environment::Lighting;
pub(crate) use theme::tool_panel;
use winit::{event::WindowEvent, window::Window};

use rayweft_view::view_tools::Direction;
/// 工具窗在一次绘制中只会提交一个导出动作，绘制完立即取走。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolExport {
    Svg,
    Linear,
}

#[derive(Default)]
pub struct ToolPanel {
    pub direction: Option<Direction>,
    pub fullscreen: bool,
    pub frame_args: Option<(rayweft_view::camera::Orbit, [u32; 2])>,
    pub(crate) export: Option<ToolExport>,
    pub svg_message: Option<String>,
    pub svg_busy: bool,
    pub hdr_ready: bool,
    pub hdr_message: Option<String>,
    pub message: Option<String>,
    pub visible: bool,
}
impl ToolPanel {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        status: &mut rayweft_status_overlay::Overlay,
        selection: &mut rayweft_view::preview::outline::Style,
    ) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.strong("光纬 · 标准视角");
            ui.horizontal_wrapped(|ui| {
                for (name, view) in Direction::ALL {
                    if ui.button(name).clicked() {
                        self.direction = Some(view);
                    }
                }
            });
            if ui.button("切换全屏").clicked() {
                self.fullscreen = true;
            }
            status.controls(ui);
            ui.separator();
            ui.strong("当前视口出图");
            if let Some(args) = &self.frame_args
                && ui
                    .button("复制出图机位")
                    .on_hover_text(
                        "复制相机与画幅参数，粘贴到 rayweft-view --render 命令末尾。不含材质和环境。",
                    )
                    .clicked()
            {
                ui.ctx().copy_text(args.0.frame_args(args.1));
                self.message = Some("已复制机位和画幅参数".into());
            }
            if ui
                .add_enabled(self.hdr_ready, egui::Button::new("保存线性 EXR…"))
                .clicked()
            {
                self.export = Some(ToolExport::Linear);
            }
            ui.small("实时光追重建帧，不含界面、显示映射与神经增强。");
            if let Some(message)=&self.hdr_message {ui.label(message);}
            if let Some(message) = &self.message {
                ui.label(message);
            }
            ui.separator();
            selection.controls(ui);
            #[cfg(windows)]
            {
                ui.separator();
                if ui.add_enabled(!self.svg_busy, egui::Button::new("导出选区七视图 SVG…")).clicked() {
                    self.export = Some(ToolExport::Svg);
                }
                ui.small("前后左右、顶底和等轴测，同一比例。仅计算选区内几何遮挡，沿用最小折角。");
                if let Some(message) = &self.svg_message { ui.label(message); }
            }
        });
    }
}
pub struct Panel {
    pub(crate) viewport_menu: Option<crate::viewport_context::Popup>,
    pub(crate) selection_edit: crate::selection_edit::Controls,
    pub(crate) collaboration: crate::collaboration_ui::Controls,
    pub(crate) selection_save: crate::selection_save::Controls,
    pub selection_ui: crate::selection_ui::Controls,
    pub tasks: Vec<crate::status::Row>,
    pub shortcuts: bool,
    #[cfg(windows)]
    pub save_model: bool,
    #[cfg(windows)]
    pub material_file: Option<(u64, rayweft_material_api::Edit)>,
    pub navigation: crate::automation::navigation::Navigation,
    pub request_nav: Option<crate::automation::navigation::Navigation>,
    pub boost: bool,
    pub material: rayweft_material_panel::MaterialPanel,
    pub prompt: Option<crate::model_queue::Prompt>,
    pub placement: Option<crate::placement::Preview>,
    pub section: crate::section_drop::Overlay,
    pub decision: Option<(u64, crate::model_queue::Choice)>,
    pub loading_only: bool,
    pub texture_plugins: Option<std::sync::Arc<rayweft_view::texture_plugins::Catalog>>,
    pub plugins_visible: bool,
    plugin_filter: String,
    plugin_message: String,
    plugin_pending: bool,
    pub tools: ToolPanel,
    pub photo: crate::photography::Controls,
    pub transform: crate::transform_panel::Editor,
    pub browser_open: bool,
    pub tree_request: bool,
    state: egui_winit::State,
    renderer: Renderer,
    pub open: bool,
    pub pending: Option<Lighting>,
    pub enhancement: Option<crate::viewport::EnhancementSnapshot>,
    pub request_enhancement: Option<bool>,
    pub pick: bool,
}
impl crate::App {
    pub(crate) fn texture_plugins_ui(&mut self, ui: &mut egui::Ui) {
        let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) else {
            return;
        };
        let Some((id, on)) = panel.plugins_ui(ui) else {
            return;
        };
        panel.plugin_pending = true;
        panel.plugin_message = "正在写入插件设置…".into();
        let catalog = self.importer.textures.clone();
        let queued = self.app_file_work(
            crate::files::Lane::Write,
            move || catalog.set_enabled(id, on),
            Self::plugins_saved,
        );
        if let Err(e) = queued {
            self.plugins_saved(Err(e));
        }
    }

    fn plugins_saved(&mut self, outcome: anyhow::Result<()>) {
        if let Some(panel) = self.view.as_mut().and_then(|v| v.panel.as_mut()) {
            panel.plugin_pending = false;
            panel.plugin_message = match outcome {
                Ok(()) => "下次打开模型生效；当前文档保持不变。".into(),
                Err(e) => format!("无法保存：{e:#}"),
            };
            self.windows.refresh("plugins");
        }
    }
}

impl Panel {
    fn plugins_ui(&mut self, ui: &mut egui::Ui) -> Option<(&'static str, bool)> {
        let mut change = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            if let Some(catalog) = &self.texture_plugins {
                ui.add(
                    egui::TextEdit::singleline(&mut self.plugin_filter)
                        .desired_width(f32::INFINITY)
                        .margin(egui::Margin::symmetric(8, 6))
                        .hint_text("搜索名称、扩展或格式"),
                );
                let query = self.plugin_filter.trim().to_lowercase();
                let mut found = false;
                for plugin in &catalog.plugins {
                    if ![plugin.title, plugin.id, plugin.description]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&query))
                    {
                        continue;
                    }
                    found = true;
                    ui.separator();
                    let mut on = catalog.enabled(plugin.id);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                !self.plugin_pending,
                                egui::Checkbox::new(&mut on, plugin.title),
                            )
                            .changed()
                        {
                            change = Some((plugin.id, on));
                        }
                        ui.small(if !on {
                            "已禁用"
                        } else if catalog.active(plugin.id) {
                            "本会话已使用"
                        } else {
                            "按需加载"
                        });
                    });
                    ui.monospace(plugin.id);
                    ui.label(plugin.description);
                }
                if !found {
                    ui.label("没有匹配的插件");
                }
                if let Some(e) = catalog.error() {
                    ui.colored_label(egui::Color32::LIGHT_RED, e);
                }
                ui.small(&self.plugin_message);
            } else {
                ui.label("尚无插件目录");
            }
        });
        change
    }
    pub fn environment_ui(&mut self, ui: &mut egui::Ui, sky: Option<&Lighting>) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            if ui.button("打开 HDR / EXR…").clicked() {
                self.pick = true;
            }
            // 打开面板不改文档，首次编辑再提交。
            let mut l = sky.cloned().unwrap_or_else(Lighting::studio);
            ui.label(&l.map.name);
            let mut dirty = false;
            card(ui, |ui| {
                ui.strong("环境光照");
                if !l.is_studio() {
                    dirty |= ui
                        .add(parameter(
                            "天球旋转",
                            Slider::new(&mut l.yaw, 0.0..=360.).suffix("°"),
                            Ramp::Amount,
                        ))
                        .changed();
                }
                dirty |= ui
                    .add(parameter(
                        "照明亮度",
                        Slider::new(&mut l.ev, -12.0..=12.).suffix(" 档"),
                        Ramp::Light,
                    ))
                    .on_hover_text("0 档使用天球原始亮度。每提高 1 档，天球光强加倍。")
                    .changed();
                dirty |= ui.checkbox(&mut l.visible, "显示环境背景").changed();
                dirty |= ui
                    .add_enabled(
                        l.visible,
                        parameter(
                            "背景补偿",
                            Slider::new(&mut l.background_ev, -8.0..=8.0).suffix(" EV"),
                            Ramp::Light,
                        ),
                    )
                    .on_hover_text("只改变相机看到的天球亮度，保留模型受光与反射")
                    .changed();
            });
            card(ui, |ui| {
                ui.strong("太阳与阴影");
                if l.key == 0. {
                    ui.small("主光已关。拖动日照盘将开启主光；天球自带太阳时可能出现双影。");
                }
                dirty |= sun::dial(ui, &mut l);
                // 实时数值报的是世界里的实际方向，不是存盘的相对方位角。
                let actual = l.sun_azimuth();
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "实际方位 {:.1}°（{}）",
                        actual,
                        sun::compass(actual)
                    ));
                    ui.label(format!("高度 {:.1}°", l.elevation));
                });
                if l.linked {
                    ui.small(format!("跟随天球 · 北向偏移 {:.1}°", l.sun_offset()));
                }
                ui.small("绕中心转动调方位，向中心拖到天顶，向外拖到地平线。");
                // 精调：直接输入实际方位与高度，或按 1° 步进。
                ui.horizontal(|ui| {
                    ui.label("方位");
                    if ui.button("−1°").on_hover_text("实际方位减 1°").clicked() {
                        l.set_sun_azimuth(actual - 1.);
                        dirty = true;
                    }
                    let mut value = actual;
                    if ui
                        .add(
                            egui::DragValue::new(&mut value)
                                .speed(0.1)
                                .range(0.0..=360.0)
                                .fixed_decimals(1)
                                .suffix("°"),
                        )
                        .on_hover_text("实际方位，可拖动或直接输入")
                        .changed()
                    {
                        l.set_sun_azimuth(value);
                        dirty = true;
                    }
                    if ui.button("+1°").on_hover_text("实际方位加 1°").clicked() {
                        l.set_sun_azimuth(actual + 1.);
                        dirty = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("高度");
                    if ui.button("−1°").on_hover_text("高度减 1°").clicked() {
                        l.elevation = (l.elevation - 1.).max(0.);
                        dirty = true;
                    }
                    let mut value = l.elevation;
                    if ui
                        .add(
                            egui::DragValue::new(&mut value)
                                .speed(0.1)
                                .range(0.0..=90.0)
                                .fixed_decimals(1)
                                .suffix("°"),
                        )
                        .on_hover_text("高度角，0° 地平、90° 天顶")
                        .changed()
                    {
                        l.elevation = value;
                        dirty = true;
                    }
                    if ui.button("+1°").on_hover_text("高度加 1°").clicked() {
                        l.elevation = (l.elevation + 1.).min(90.);
                        dirty = true;
                    }
                });
                if !l.is_studio() {
                    let bearing = l.sun_azimuth();
                    if ui.checkbox(&mut l.linked, "方位跟随天球旋转").changed() {
                        l.set_sun_azimuth(bearing);
                        dirty = true;
                    }
                }
                dirty |= ui
                    .add(parameter(
                        "主光倍率",
                        Slider::new(&mut l.key, 0.0..=8.),
                        Ramp::Light,
                    ))
                    .changed();
                dirty |= ui
                    .add(parameter(
                        "太阳角直径",
                        Slider::new(&mut l.diameter, 0.1..=30.).suffix("°"),
                        Ramp::Amount,
                    ))
                    .changed();
                ui.weak("角直径越大，阴影边缘越柔和");
            });
            if ui.button("重置光照").clicked() {
                l = l.reset();
                dirty = true;
            }
            if dirty {
                self.pending = Some(l);
            }
        });
    }
    pub fn new(window: &Window, device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let state = egui_state(window);
        Self {
            viewport_menu: None,
            selection_edit: Default::default(),
            collaboration: Default::default(),
            selection_save: Default::default(),
            selection_ui: Default::default(),
            #[cfg(windows)]
            save_model: false,
            #[cfg(windows)]
            material_file: None,
            shortcuts: false,
            navigation: Default::default(),
            request_nav: None,
            boost: false,
            tree_request: false,
            state,
            renderer: Renderer::new(device, format, Default::default()),
            open: true,
            pending: None,
            enhancement: None,
            request_enhancement: None,
            pick: false,
            material: Default::default(),
            texture_plugins: None,
            plugins_visible: false,
            plugin_filter: String::new(),
            plugin_message: String::new(),
            plugin_pending: false,
            tools: ToolPanel::default(),
            photo: Default::default(),
            transform: Default::default(),
            tasks: Vec::new(),
            placement: None,
            section: Default::default(),
            prompt: None,
            decision: None,
            loading_only: false,
            browser_open: false,
        }
    }
    pub(crate) fn egui_context(&self) -> egui::Context {
        self.state.egui_ctx().clone()
    }
    pub(crate) fn modal(&self) -> bool {
        self.collaboration.modal() || self.modal_except_collaboration()
    }
    // AI 删除确认自己不构成外部冲突，其余模态窗口仍优先。
    pub(crate) fn modal_except_collaboration(&self) -> bool {
        self.prompt.is_some()
            || self.section.modal()
            || self.viewport_menu.is_some()
            || self.selection_edit.modal()
            || self.selection_save.modal()
    }
    pub fn event(
        &mut self,
        window: &Window,
        event: &WindowEvent,
        gesture: crate::input::Gesture,
    ) -> bool {
        if self.modal() {
            let r = self.state.on_window_event(window, event);
            if r.repaint && !matches!(event, WindowEvent::RedrawRequested) {
                window.request_redraw();
            }
            return true;
        }
        if self.transform.handle_event(
            self.state.egui_ctx(),
            event,
            !self.material.picking && !self.section.painting() && self.photo.progress.is_none(),
            gesture,
        ) {
            window.request_redraw();
            return true;
        }
        let response = self.state.on_window_event(window, event);
        if self.material.picking && matches!(event, WindowEvent::Focused(false)) {
            self.material.cancel();
            window.request_redraw();
            return true;
        }
        // egui-winit 对 RedrawRequested 本身也返回 repaint=true，但本次事件
        // 已经会绘制。再次请求会把空闲预览变成无条件垂直同步循环。
        // 输入、进度、光追累积和 egui 自身动画仍由各自的唤醒源调度。
        if response.repaint && !matches!(event, WindowEvent::RedrawRequested) {
            window.request_redraw();
        }
        response.consumed
    }
    // 只作用于 egui 的虚拟指针，不移动系统鼠标、不向其他进程发送输入。
    pub fn hover(&mut self, position: egui::Pos2) {
        self.state
            .egui_input_mut()
            .events
            .push(egui::Event::PointerMoved(position));
    }
    pub fn paint(
        &mut self,
        window: &Window,
        target: PaintTarget<'_>,
        material_ready: bool,
        mut overlay: Option<(
            &mut rayweft_status_overlay::Overlay,
            rayweft_status_overlay::Activity,
        )>,
    ) {
        let raw = self.state.take_egui_input(window);
        let ctx = self.state.egui_ctx().clone();
        let output = ctx.run_ui(raw, |root| {
            if let Some((ref mut status, activity)) = overlay {
                status.paint(root.ctx(), activity);
            }
            if !self.tasks.is_empty() {
                egui::Area::new("model-progress".into())
                    .anchor(egui::Align2::CENTER_BOTTOM, [0., -24.])
                    .interactable(false)
                    .order(egui::Order::Foreground)
                    .show(root.ctx(), |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            ui.set_width(320.);
                            for row in &self.tasks {
                                ui.horizontal(|ui| {
                                    if row.failed {
                                        ui.colored_label(egui::Color32::LIGHT_RED, "失败");
                                    } else {
                                        ui.spinner();
                                    }
                                    ui.label(row.label);
                                    if let Some((done, total)) = row.count {
                                        ui.small(format!("{done}/{total}"));
                                    }
                                    if !row.failed {
                                        ui.weak(format!(
                                            "{:.1} 秒",
                                            row.start.elapsed().as_secs_f32()
                                        ));
                                    }
                                });
                            }
                        });
                    });
            }
            if let Some(prompt) = &self.prompt {
                if let Some(choice) = prompt.show(root.ctx()) {
                    self.decision = Some((prompt.ticket, choice));
                }
                return;
            }
            if self.loading_only {
                return;
            }
            if let Some(popup) = &mut self.viewport_menu {
                if popup.dismissed(root.ctx()) {
                    self.viewport_menu = None;
                    root.ctx().request_repaint();
                }
                return;
            }
            if self.collaboration.modal() {
                self.collaboration.confirmation(root.ctx());
                return;
            }
            if self.selection_edit.modal() {
                self.selection_edit.show(root.ctx());
                return;
            }
            if self.selection_save.modal() {
                self.selection_save.show(root.ctx());
                return;
            }
            // 独立于环境窗口；关闭参数或资源浏览器后仍可直接添加天球。
            egui::Area::new(egui::Id::new("environment-toolbar"))
                .fixed_pos(egui::pos2(12., 12.))
                .movable(false)
                .show(root.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width((root.ctx().content_rect().width() - 52.).max(260.));
                        ui.horizontal_wrapped(|ui| {
                            if let Some(notice) = self.photo.notice {
                                ui.colored_label(egui::Color32::LIGHT_YELLOW, notice);
                            } else if let Some(version) =
                                self.photo.displayed.filter(|v| v.task != 0)
                            {
                                ui.small(format!(
                                    "任务 {} · v{} · 新增 {} 帧 · {}",
                                    version.task,
                                    version.version,
                                    version.step,
                                    if version.complete {
                                        "最终成片"
                                    } else {
                                        "阶段成片"
                                    }
                                ));
                            }
                            if let Some(stage) = self.photo.page_progress {
                                ui.small(stage.to_string());
                            }
                            let mut nav = self.navigation;
                            nav.ui(ui, self.boost);
                            if nav != self.navigation {
                                self.request_nav = Some(nav);
                                root.ctx().request_repaint();
                            }
                            self.selection_ui.toolbar(ui);
                            self.collaboration.toolbar(ui);
                            if ui
                                .selectable_label(self.shortcuts, "命令与快捷键")
                                .clicked()
                            {
                                self.shortcuts = !self.shortcuts;
                            }
                            #[cfg(windows)]
                            if ui.button("保存模型…").clicked() {
                                self.save_model = true;
                            }
                            if !self.material.picking && self.photo.progress.is_none() {
                                self.transform.box_toolbar(ui);
                                self.section
                                    .toolbar(ui, material_ready.then_some(self.material.selected));
                            }
                            if ui.button("实体树").clicked() {
                                self.tree_request = true;
                            }
                            if ui
                                .button(egui::RichText::new("＋ 添加 HDR").strong())
                                .on_hover_text("打开本地 HDR 或 EXR，也可以将文件拖进窗口")
                                .clicked()
                            {
                                self.pick = true;
                            }
                            if ui.selectable_label(self.photo.open, "摄像出图").clicked() {
                                self.photo.open = !self.photo.open;
                            }
                            if ui.button("在线天球 · Poly Haven").clicked() {
                                self.browser_open = true;
                            }
                            if material_ready
                                && ui
                                    .selectable_label(self.material.open, "材质调节")
                                    .clicked()
                            {
                                self.material.open = !self.material.open;
                            }
                            if ui
                                .selectable_label(self.transform.open, "实体属性")
                                .clicked()
                            {
                                self.transform.open = !self.transform.open;
                                self.transform.refresh = self.transform.open;
                            }
                            if ui
                                .selectable_label(self.tools.visible, "查看工具")
                                .clicked()
                            {
                                self.tools.visible = !self.tools.visible;
                            }
                            if ui
                                .selectable_label(self.plugins_visible, "导入插件")
                                .clicked()
                            {
                                self.plugins_visible = !self.plugins_visible;
                            }
                            if let Some(snapshot) = &self.enhancement {
                                let mut requested = snapshot.requested;
                                let response = ui.checkbox(&mut requested, snapshot.label);
                                if response.changed() {
                                    self.request_enhancement = Some(requested);
                                }
                                response.on_hover_text(snapshot.status.as_ref());
                                if snapshot.failed {
                                    ui.colored_label(egui::Color32::LIGHT_RED, "未启用")
                                        .on_hover_text(snapshot.status.as_ref());
                                    if ui.button("重试增强").clicked() {
                                        self.request_enhancement = Some(true);
                                    }
                                    if ui.button("关闭增强并重新预览").clicked() {
                                        self.request_enhancement = Some(false);
                                    }
                                } else if snapshot.requested {
                                    ui.small(snapshot.status.as_ref());
                                }
                            }
                            if ui.selectable_label(self.open, "环境参数").clicked() {
                                self.open = !self.open;
                            }
                        });
                    });
                });
            if self.material.picking
                || self.photo.progress.is_some()
                || !material_ready
                || self.placement.is_some()
                || self.prompt.is_some()
            {
                self.section.cancel_brush();
            }
            self.section.paint(root.ctx(), self.tools.frame_args);
            if let (Some(p), Some((camera, size))) = (self.placement, self.tools.frame_args) {
                p.paint(root.ctx(), camera, size);
            }
            self.transform.overlay(
                root.ctx(),
                self.tools.frame_args.filter(|_| {
                    !self.material.picking
                        && !self.section.painting()
                        && self.photo.progress.is_none()
                }),
            );
            if material_ready && self.material.open {
                self.material.overlay(root.ctx());
            } else {
                self.material.cancel();
            }
        });
        let mut output = output;
        self.state
            .handle_platform_output(window, std::mem::take(&mut output.platform_output));
        // egui 首次测量浮层后需要再绘一帧；静止时没有连续光追帧兜底。
        if self.tasks.is_empty() && ctx.has_requested_repaint() {
            window.request_redraw();
        }
        submit(
            &mut self.renderer,
            window.inner_size(),
            &ctx,
            output,
            target,
        );
    }
}
pub(crate) fn ui_context() -> egui::Context {
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    // 首个界面初始化一次系统字体。其它面板共享字节，不再为每个新窗口读盘。
    static FONTS: std::sync::OnceLock<Option<FontDefinitions>> = std::sync::OnceLock::new();
    if let Some(fonts) = FONTS.get_or_init(|| {
        let root = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "C:/Windows".into())
            .join("Fonts");
        let bytes = ["msyh.ttc", "simhei.ttf", "simsun.ttc"]
            .iter()
            .find_map(|name| std::fs::read(root.join(name)).ok())?;
        let mut fonts = FontDefinitions::default();
        fonts
            .font_data
            .insert("zh".into(), FontData::from_owned(bytes).into());
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("zh".into());
        }
        Some(fonts)
    }) {
        ctx.set_fonts(fonts.clone());
    }
    ctx
}

pub fn egui_state(window: &Window) -> egui_winit::State {
    egui_winit::State::new(
        ui_context(),
        egui::ViewportId::ROOT,
        window,
        Some(window.scale_factor() as f32),
        window.theme(),
        None,
    )
}
/// 同一帧的设备、队列和颜色附件。主视口叠加界面，独立工具窗清屏后绘制。
pub(crate) struct PaintTarget<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub color: &'a wgpu::TextureView,
    pub load: wgpu::LoadOp<wgpu::Color>,
}

pub(crate) fn submit(
    renderer: &mut Renderer,
    size: winit::dpi::PhysicalSize<u32>,
    ctx: &egui::Context,
    output: egui::FullOutput,
    target: PaintTarget<'_>,
) {
    let PaintTarget {
        device,
        queue,
        color,
        load,
    } = target;
    let screen = ScreenDescriptor {
        size_in_pixels: [size.width, size.height],
        pixels_per_point: output.pixels_per_point,
    };
    let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
    for (id, delta) in &output.textures_delta.set {
        for part in delta {
            renderer.update_texture(device, queue, *id, part);
        }
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    let callbacks = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
    {
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("environment controls"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            })
            .forget_lifetime();
        renderer.render(&mut pass, &jobs, &screen);
    }
    queue.submit(callbacks.into_iter().chain([encoder.finish()]));
    for id in &output.textures_delta.free {
        renderer.free_texture(id);
    }
}

#[cfg(test)]
#[path = "../tests/unit/panel.rs"]
mod tests;
