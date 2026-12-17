//! 中文环境面板；场景截图仅含模型和天空，UI 在呈现前独立叠加。
use egui::{FontData, FontDefinitions, FontFamily, Slider};
use egui_wgpu::{Renderer, ScreenDescriptor};
use rayweft_view::environment::Lighting;
use winit::{event::WindowEvent, window::Window};

use rayweft_view::view_tools::Direction;
#[derive(Default)]
pub struct ToolPanel {
    pub direction: Option<Direction>,
    pub fullscreen: bool,
    pub frame_args: Option<(rayweft_view::camera::Orbit, [u32; 2])>,
    pub export_hdr: bool,
    pub hdr_ready: bool,
    pub message: Option<String>,
    visible: bool,
}
impl ToolPanel {
    fn show(&mut self, ctx: &egui::Context) {
        egui::Window::new("查看工具")
            .open(&mut self.visible)
            .default_pos([12., 68.])
            .resizable(false)
            .show(ctx, |ui| {
                ui.strong("光纬 · 标准视角");
                ui.horizontal(|ui| {
                    for (name, view) in Direction::ALL {
                        if ui.button(name).clicked() {
                            self.direction = Some(view);
                        }
                    }
                });
                if ui.button("切换全屏  F11").clicked() {
                    self.fullscreen = true;
                }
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
                    self.export_hdr = true;
                }
                ui.small("实时光追重建帧，不含界面、显示映射与神经增强。");
                if let Some(message) = &self.message {
                    ui.label(message);
                }
            });
    }
}
pub struct Panel {
    pub tasks: Vec<crate::status::Row>,
    pub material: rayweft_material_panel::MaterialPanel,
    pub loading_only: bool,
    pub texture_plugins: Option<std::sync::Arc<rayweft_view::texture_plugins::Catalog>>,
    plugins_visible: bool,
    plugin_filter: String,
    plugin_message: String,
    pub tools: ToolPanel,
    pub photo: crate::photography::Controls,
    pub transform: crate::transform_panel::Editor,
    pub browser: crate::browser::Browser,
    pub tree_request: bool,
    state: egui_winit::State,
    renderer: Renderer,
    pub open: bool,
    pub pending: Option<Lighting>,
    pub enhancement: Option<crate::viewport::EnhancementSnapshot>,
    pub request_enhancement: Option<bool>,
    pub pick: bool,
}
impl Panel {
    pub fn new(window: &Window, device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let state = egui_state(window);
        Self {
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
            tools: ToolPanel::default(),
            photo: Default::default(),
            transform: Default::default(),
            tasks: Vec::new(),
            loading_only: false,
            browser: Default::default(),
        }
    }
    pub fn reply(&mut self, r: anyhow::Result<crate::browser::Reply>) {
        self.browser.reply(self.state.egui_ctx(), r);
    }
    pub fn event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        if self.transform.handle_event(
            self.state.egui_ctx(),
            event,
            self.tools.hdr_ready && !self.material.picking && self.photo.progress.is_none(),
        ) {
            window.request_redraw();
            return true;
        }
        let response = self.state.on_window_event(window, event);
        if self.material.picking
            && (matches!(event,WindowEvent::KeyboardInput{event,..} if event.state.is_pressed() && event.logical_key==winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape))
                || matches!(
                    event,
                    WindowEvent::MouseInput {
                        button: winit::event::MouseButton::Right,
                        state: winit::event::ElementState::Pressed,
                        ..
                    } | WindowEvent::Focused(false)
                ))
        {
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
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        color: &wgpu::TextureView,
        sky: Option<&Lighting>,
        materials: Option<(&rayweft_material_panel::PanelClient, bool)>,
    ) {
        let raw = self.state.take_egui_input(window);
        let ctx = self.state.egui_ctx().clone();
        let output = ctx.run_ui(raw, |root| {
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
            if self.loading_only {
                return;
            }
            // 独立于环境窗口；关闭参数或资源浏览器后仍可直接添加天球。
            egui::Area::new(egui::Id::new("environment-toolbar"))
                .fixed_pos(egui::pos2(12., 12.))
                .movable(false)
                .show(root.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().button_padding = egui::vec2(9., 5.);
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
                            self.browser.button(ui);
                            if materials.is_some()
                                && ui
                                    .selectable_label(self.material.open, "材质调节")
                                    .clicked()
                            {
                                self.material.open = !self.material.open;
                                if self.material.open {
                                    self.open = false;
                                }
                            }
                            if ui
                                .selectable_label(self.transform.open, "实体变换")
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
                                } else if snapshot.requested {
                                    ui.small(snapshot.status.as_ref());
                                }
                            }
                            if ui.selectable_label(self.open, "环境参数  H").clicked() {
                                self.open = !self.open;
                                if self.open {
                                    self.material.open = false;
                                }
                            }
                        });
                    });
                });
            self.transform.show(root.ctx());
            self.transform.overlay(
                root.ctx(),
                self.tools.frame_args.filter(|_| {
                    self.tools.hdr_ready && !self.material.picking && self.photo.progress.is_none()
                }),
            );
            if let Some((layer, rt)) = materials {
                self.material.show(root.ctx(), layer, rt);
            } else {
                self.material.cancel();
            }
            if let Some(catalog) = &self.texture_plugins {
                egui::Window::new("导入插件 · glTF 纹理")
                    .open(&mut self.plugins_visible)
                    .show(root.ctx(), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.plugin_filter)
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
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut on, plugin.title).changed() {
                                    self.plugin_message = match catalog.set_enabled(plugin.id, on) {
                                        Ok(()) => "下次打开模型生效；当前文档保持不变。".into(),
                                        Err(e) => format!("无法保存：{e:#}"),
                                    };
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
                    });
            }
            self.tools.show(root.ctx());
            self.photo
                .show(root.ctx(), self.tools.frame_args, self.tools.hdr_ready);
            self.browser.show(root.ctx());
            egui::Window::new("环境光照")
                .default_width(280.)
                .anchor(egui::Align2::RIGHT_TOP, [-14., 14.])
                .resizable(false)
                .open(&mut self.open)
                .show(root.ctx(), |ui| {
                    if ui.button("打开 HDR / EXR…").clicked() {
                        self.pick = true;
                    }
                    let Some(mut l) = sky.cloned() else {
                        ui.label("拖入全景图，为模型照明");
                        return;
                    };
                    ui.label(&l.map.name);
                    ui.separator();
                    let mut dirty = ui
                        .add(Slider::new(&mut l.yaw, 0.0..=360.).text("旋转").suffix("°"))
                        .changed();
                    dirty |= ui
                        .add(
                            Slider::new(&mut l.ev, -12.0..=12.)
                                .text("曝光")
                                .suffix(" EV"),
                        )
                        .changed();
                    dirty |= ui.checkbox(&mut l.visible, "显示环境背景").changed();
                    dirty |= ui
                        .add_enabled(
                            l.visible,
                            Slider::new(&mut l.background_ev, -8.0..=8.0)
                                .text("背景补偿")
                                .suffix(" EV"),
                        )
                        .on_hover_text("只改变相机看到的天球亮度，保留模型受光与反射")
                        .changed();
                    ui.separator();
                    ui.strong("太阳与阴影");
                    dirty |= ui
                        .add(Slider::new(&mut l.key, 0.0..=8.).text("主光倍率"))
                        .changed();
                    dirty |= ui.checkbox(&mut l.linked, "方位跟随天球旋转").changed();
                    dirty |= ui
                        .add(
                            Slider::new(&mut l.azimuth, 0.0..=360.)
                                .text("方位角")
                                .suffix("°"),
                        )
                        .changed();
                    dirty |= ui
                        .add(
                            Slider::new(&mut l.elevation, 0.0..=90.)
                                .text("高度角")
                                .suffix("°"),
                        )
                        .changed();
                    dirty |= ui
                        .add(
                            Slider::new(&mut l.diameter, 0.1..=30.)
                                .text("太阳角直径")
                                .suffix("°"),
                        )
                        .changed();
                    ui.weak("角直径越大，阴影边缘越柔和");
                    if ui.button("重置光照").clicked() {
                        l = Lighting::new(l.map);
                        dirty = true;
                    }
                    if dirty {
                        self.pending = Some(l);
                    }
                });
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
            window,
            &ctx,
            output,
            device,
            queue,
            color,
            wgpu::LoadOp::Load,
        );
    }
}
pub fn egui_state(window: &Window) -> egui_winit::State {
    let ctx = egui::Context::default();
    // 只在本机读取系统字体，安装包不分发商业字体。
    let root = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:/Windows".into())
        .join("Fonts");
    if let Some(bytes) = ["msyh.ttc", "simhei.ttf", "simsun.ttc"]
        .iter()
        .find_map(|name| std::fs::read(root.join(name)).ok())
    {
        let mut fonts = FontDefinitions::default();
        fonts
            .font_data
            .insert("zh".into(), FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("zh".into());
        ctx.set_fonts(fonts);
    }
    let state = egui_winit::State::new(
        ctx,
        egui::ViewportId::ROOT,
        window,
        Some(window.scale_factor() as f32),
        window.theme(),
        None,
    );
    state
}
pub fn submit(
    renderer: &mut Renderer,
    window: &Window,
    ctx: &egui::Context,
    output: egui::FullOutput,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    color: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) {
    let size = window.inner_size();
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
