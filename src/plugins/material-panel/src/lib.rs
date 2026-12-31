use cordis::{Context, Plugin, Service, service::ServicePublishError};
use rayweft_material_api::{Edit, Materials};
use std::sync::Arc;
mod normals;
pub struct PanelPlugin;
pub struct PanelClient(pub Arc<Materials>);
impl Service for PanelClient {
    const NAME: &'static str = "rayweft/material-panel";
}
impl Plugin for PanelPlugin {
    type Config = Arc<Materials>;
    type Input = Arc<Materials>;
    type PrepareError = std::convert::Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, api: Self::Config) -> Result<Self::Input, Self::PrepareError> {
        Ok(api)
    }
    async fn apply(&self, ctx: Context, api: &Self::Input) -> Result<(), Self::ApplyError> {
        let _p = ctx.provide(Arc::new(PanelClient(api.clone())))?;
        Ok(())
    }
}

#[derive(Default)]
pub struct MaterialPanel {
    pub open: bool,
    pub status: Option<String>,
    /// 资产导出的反馈独立于当前行的编辑错误和绘制提示。
    pub export_status: rayweft_ui::SaveFeedback,
    pub picking: bool,
    pub bucket: bool,
    pub hint: String,
    pub paint_hint: String,
    pub selected: usize,
    pending: Option<Edit>,
    pub error: Option<String>,
    filter: String,
    linked: bool,
    clipboard: Option<rayweft_material_api::Recipe>,
    thumbs: [Option<(Arc<image::RgbaImage>, egui::TextureHandle)>; 8],
    document: Option<u64>,
    gesture: u64,
    tab: usize,
    browse: bool,
    miss: bool,
    powers: std::collections::HashMap<usize, f32>,
    normals: normals::Panel,
    /// 关闭置换前的幅度，重新启用时恢复。
    heights: std::collections::HashMap<usize, f32>,
    // 幅度和细分滑动期间仅预览数值，松开时提交一次几何。
    height_drag: Option<(usize, u64, f32, u32)>,
    /// 宿主最近一次置换失败的原因。
    height_note: Option<String>,
    /// 本帧指针所在的材质行：拖入的文件落到这一行，而不是总是当前行。
    hover_row: Option<usize>,
    /// 拖入面板的文件与目标行。面板不读文件，由宿主在绘制后取走并走材质读取事务。
    dropped: Option<(usize, std::path::PathBuf)>,
}
use egui::{Color32 as C, Pos2, RichText as Text, Stroke, Ui, vec2};
use rayweft_ui::{Ramp, card, material_parameter as parameter};
const ACCENT: C = C::from_rgb(103, 220, 199);
const INK: C = C::from_rgb(22, 26, 33);
fn title(ui: &mut Ui, text: &str) {
    ui.label(Text::new(text).strong().color(ui.visuals().hyperlink_color));
}

// 不把共享影响藏在滚动区底部：调参数前就能看到这个材质的修改范围。
fn editor_title(ui: &mut Ui, text: &str) {
    let size = vec2(
        ui.available_width(),
        ui.text_style_height(&egui::TextStyle::Body),
    );
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            title(ui, text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(Text::new("共用此材质的面会同步更新").small().weak());
            });
        },
    );
}

// 鼠标热点在取样尖端；直接绘制在最上层，不能创建会吞掉下一次点击的交互区。
// 矢量轮廓的原点就是拾取热点。深色包边在高光与暗场上都清楚。
fn pipette(p: &egui::Painter, tip: Pos2, c: C) {
    let q = |x, y| tip + vec2(x, y);
    let body = vec![
        q(0., 0.),
        q(1.6, -5.),
        q(10., -13.4),
        q(13.4, -10.),
        q(5., -1.6),
    ];
    p.add(egui::Shape::convex_polygon(
        body.clone(),
        INK,
        Stroke::new(3.4, INK),
    ));
    p.add(egui::Shape::convex_polygon(
        body,
        C::from_rgb(46, 68, 78),
        Stroke::new(1.45, C::WHITE),
    ));
    p.line_segment([q(2., -2.), q(7., -7.)], Stroke::new(2., c));
    for (width, color) in [(8., INK), (5., c)] {
        p.line_segment([q(11.5, -11.5), q(16., -16.)], Stroke::new(width, color));
        p.line_segment(
            [q(7.5, -14.), q(14., -7.5)],
            Stroke::new(width * 0.56, color),
        );
    }
    p.line_segment([q(12., -14.), q(14., -16.)], Stroke::new(1., C::WHITE));
    p.circle_filled(tip, 1.35, c);
}
fn bucket(p: &egui::Painter, tip: Pos2, c: C) {
    let q = |x, y| tip + vec2(x, y);
    let body = vec![q(0., -8.), q(11., -19.), q(21., -9.), q(10., 2.)];
    p.add(egui::Shape::convex_polygon(
        body.clone(),
        INK,
        Stroke::new(4., INK),
    ));
    p.add(egui::Shape::convex_polygon(
        body,
        C::from_rgb(50, 63, 84),
        Stroke::new(1.5, C::WHITE),
    ));
    p.add(egui::Shape::convex_polygon(
        vec![q(0., -8.), q(19., -8.), q(10., 1.)],
        c,
        Stroke::NONE,
    ));
    p.line_segment([q(4., -20.), q(11., -13.)], Stroke::new(4., INK));
    p.line_segment([q(4., -20.), q(11., -13.)], Stroke::new(1.6, C::WHITE));
    p.circle_filled(q(11., -13.), 1.9, C::WHITE);
    p.line_segment([q(0., -8.), tip], Stroke::new(3.5, INK));
    p.line_segment([q(0., -8.), tip], Stroke::new(1.8, c));
    p.circle_filled(tip, 3., INK);
    p.circle_filled(tip, 2., c);
}
fn cursor(ctx: &egui::Context, miss: bool, paint: bool, hint: &str) {
    if ctx.is_pointer_over_egui() {
        return;
    }
    let Some(at) = ctx.pointer_hover_pos() else {
        return;
    };
    ctx.set_cursor_icon(egui::CursorIcon::None);
    let p = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        "sample-tip".into(),
    ));
    let c = if miss {
        C::LIGHT_YELLOW
    } else if paint {
        C::from_rgb(255, 179, 91)
    } else {
        ACCENT
    };
    if paint {
        bucket(&p, at, c);
    } else {
        pipette(&p, at, c);
    }
    let area = ctx.content_rect().shrink(4.);
    let text = if miss {
        format!("未命中 · {hint}")
    } else {
        hint.to_owned()
    };
    let galley = p.layout(
        text,
        egui::FontId::proportional(15.),
        c,
        (area.width() - 28.).max(60.),
    );
    let size = galley.size() + vec2(20., 12.);
    let x = (at.x + 18.).min(area.right() - size.x).max(area.left());
    let y = if at.y + size.y + 14. > area.bottom() {
        at.y - 30. - size.y
    } else {
        at.y + 14.
    };
    let rect = egui::Rect::from_min_size(egui::pos2(x, y), size);
    p.rect_filled(rect, 7., INK);
    p.galley(rect.min + vec2(10., 6.), galley, c);
}
impl MaterialPanel {
    pub fn painted(&mut self, status: String) {
        self.status = Some(status);
        self.error = None;
        self.miss = false;
    }
    pub fn cancel(&mut self) {
        self.picking = false;
        self.bucket = false;
        self.hint.clear();
        self.paint_hint.clear();
        self.miss = false;
    }
    pub fn select(&mut self, index: Option<usize>) {
        self.cancel();
        self.sample(index);
    }
    /// 视口取材保持工具激活；从列表选材则走 select。
    pub fn sample(&mut self, index: Option<usize>) {
        if let Some(i) = index {
            self.miss = false;
            self.selected = i;
            self.filter.clear();
            self.browse = false;
            self.error = None;
            self.status = None;
        } else {
            self.miss = true;
        }
    }
    pub fn release_textures(&mut self) {
        self.thumbs = Default::default();
        self.cancel();
    }
    pub fn overlay(&self, ctx: &egui::Context) {
        if self.picking && self.open {
            cursor(
                ctx,
                self.miss,
                self.bucket,
                if self.bucket {
                    &self.paint_hint
                } else {
                    &self.hint
                },
            );
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui, client: &PanelClient, rt: bool) {
        if let Some((document, edit)) = self.draw(ui, client, rt) {
            self.submit(client, document, edit);
        }
    }

    /// 使用独立原生窗的宿主可以在归还窗口之后、同一事件内处理文件请求。
    /// 普通消费者仍可用 show 通过 Cordis 服务提交全部命令。
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        client: &PanelClient,
        rt: bool,
    ) -> Option<(u64, Edit)> {
        let ctx = ui.ctx().clone();
        let Some(layer) = client.0.snapshot() else {
            ui.label("当前文档尚无可用的材质层");
            self.cancel();
            return None;
        };
        if self.document != Some(layer.document) {
            self.document = Some(layer.document);
            // 首帧可能晚于第一次取材。新文档由宿主创建默认面板，不能在此覆盖取材结果。
            if self.selected >= layer.entries.len() {
                self.selected = 0;
            }
            self.powers.clear();
            self.heights.clear();
            self.height_drag = None;
            self.thumbs = Default::default();
        }
        if !self.open {
            self.cancel();
            return None;
        }
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.gesture = self.gesture.wrapping_add(1);
        }
        self.hover_row = None;
        self.contents(ui, &layer, rt);
        // 拖入面板的文件落到本帧指针所在的材质行；否则落到当前行。
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(file) = dropped.first() {
            let path = file.path().to_path_buf();
            if !path.as_os_str().is_empty() {
                let row = self.hover_row.unwrap_or(self.selected);
                self.dropped = Some((row, path));
            }
        }
        self.pending.take().map(|edit| (layer.document, edit))
    }

    /// 宿主在面板绘制后取走拖入的文件与目标行。面板不读取文件，也不判断格式。
    pub fn take_dropped(&mut self) -> Option<(usize, std::path::PathBuf)> {
        self.dropped.take()
    }

    pub fn submit(&mut self, client: &PanelClient, document: u64, edit: Edit) {
        let export = edit.is_export();
        let file = edit.is_file_request();
        match client.0.submit(document, edit) {
            Err(e) if export => self.export_status.failed(format!("无法开始保存：{e:#}")),
            Err(e) => self.error = Some(e.to_string()),
            Ok(()) if !file => self.error = None,
            Ok(()) => {}
        }
    }

    // 原生宿主已提供标题栏、关闭按钮、底板和边距。这里只保留常驻的材质选择器，
    // 编辑区和材质列表二选一，各自使用余下的整个客户区，避免双层滚动。
    fn contents(&mut self, ui: &mut Ui, layer: &rayweft_material_api::Snapshot, rt: bool) {
        // 菜单和直达按钮都指向本帧显示的材质，列表缩短时先修正行号。
        self.selected = self.selected.min(layer.entries.len().saturating_sub(1));
        ui.horizontal(|ui| {
            // 复用标题行，不能再挤掉表面参数区的最后一条渐变。窄窗已有原生标题。
            let width = ui.available_width();
            if width >= 400. || layer.entries.is_empty() {
                ui.heading("材质");
            }
            if let Some(entry) = layer.entries.get(self.selected) {
                if ui
                    .button("另存当前材质…")
                    .on_hover_text(format!(
                        "另存 #{} {} 的编辑值为可独立载入的 USDZ 单文件（含贴图）或 MaterialX，即使关闭覆盖也保留修改。",
                        self.selected + 1,
                        entry.name
                    ))
                    .clicked()
                {
                    self.pending = Some(Edit::SaveMaterial(self.selected));
                }
                if width >= 350. {
                    ui.weak(format!("#{} / {}", self.selected + 1, layer.entries.len()));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button("保存与导入", |ui| {
                    ui.set_min_width(175.);
                    title(ui, "保存模型及材质");
                    for (label, hint, cmd) in [
                        (
                            "USDC  ·  二进制工程",
                            "保存可继续编辑的二进制 USD 工程",
                            Edit::SaveModel,
                        ),
                        (
                            "USDZ  ·  单文件交付",
                            "导出 USDZ 单文件交付",
                            Edit::ExportBundle,
                        ),
                        ("USDA  ·  文本场景", "导出 USDA 文本场景", Edit::ExportText),
                        (
                            "保存材质…",
                            "把当前行另存为 USDZ 或 MaterialX 单材质文件",
                            Edit::SaveMaterial(self.selected),
                        ),
                        (
                            "载入材质…",
                            "把 USDZ、MaterialX 或已安装材质插件的文件载入当前行",
                            Edit::LoadMaterial(self.selected),
                        ),
                    ] {
                        let needs_row =
                            matches!(cmd, Edit::SaveMaterial(_) | Edit::LoadMaterial(_));
                        if ui
                            .add_enabled(
                                !needs_row || !layer.entries.is_empty(),
                                egui::Button::new(label),
                            )
                            .on_hover_text(hint)
                            .clicked()
                        {
                            self.pending = Some(cmd);
                            ui.close();
                        }
                    }
                });
                let mut on = layer.enabled;
                if ui
                    .checkbox(&mut on, "覆盖")
                    .on_hover_text("关闭以对比原始材质")
                    .changed()
                {
                    self.pending = Some(Edit::Enable(on));
                }
            });
        });
        self.export_status.show(ui);
        if layer.entries.is_empty() {
            ui.label("没有可编辑材质");
            return;
        }
        let i = self.selected;
        let e = &layer.entries[i];
        ui.horizontal(|ui| {
            let compact = ui.available_width() < 340.;
            let caption = match (self.picking, compact) {
                (true, _) => "取材中",
                (false, true) => "取材",
                (false, false) => "吸取材质",
            };
            let btn = ui.add_sized(
                [if compact { 90. } else { 120. }, 36.],
                egui::Button::new(format!("      {caption}")).selected(self.picking),
            );
            let btn = btn.on_hover_text(concat!(
                "吸取表面材质。临时切换到油漆桶后，当前材质会覆盖命中的材质槽，",
                "共享该槽的面同步变化，可撤销。"
            ));
            pipette(ui.painter(), btn.rect.left_center() + vec2(9., 9.), ACCENT);
            if btn.clicked() {
                if self.picking {
                    self.cancel();
                } else {
                    self.picking = true;
                }
                self.miss = false;
                self.browse = false;
            }
            let [r, g, b] = e.value.color;
            let color = C::from(egui::Rgba::from_rgb(r, g, b));
            let (rect, _) = ui.allocate_exact_size(vec2(30., 30.), egui::Sense::hover());
            ui.painter().rect_filled(rect, 6., color);
            let mark = if e.changed { "•  " } else { "" };
            let name = ui
                .add_sized(
                    [ui.available_width(), 36.],
                    egui::Button::new(format!("{mark}{}", e.name))
                        .right_text(if self.browse { "▲" } else { "▼" })
                        .selected(self.browse)
                        .truncate(),
                )
                .on_hover_text(format!(
                    "#{}  {} · 切换材质，或把材质文件拖到此行",
                    i + 1,
                    e.name
                ));
            if name.hovered() {
                self.hover_row = Some(i);
            }
            if name.clicked() {
                self.browse = !self.browse;
                self.cancel();
            }
        });
        if self.browse {
            self.choices(ui, layer);
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt(("editor", self.tab))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.height_note = layer.height_note.clone();
                self.editor(ui, e, layer.enabled, rt)
            });
    }

    fn choices(&mut self, ui: &mut Ui, layer: &rayweft_material_api::Snapshot) {
        card(ui, |ui| {
            let input = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .margin(egui::Margin::symmetric(8, 6))
                    .hint_text("搜索名称或编号")
                    .desired_width(f32::INFINITY),
            );
            if input.gained_focus() {
                self.cancel();
            }
            let q = self.filter.trim().to_lowercase();
            let choices: Vec<_> = layer
                .entries
                .iter()
                .enumerate()
                .filter(|(j, v)| {
                    q.is_empty() || v.name.to_lowercase().contains(&q) || (j + 1).to_string() == q
                })
                .collect();
            if choices.is_empty() {
                ui.label("未找到匹配材质");
            }
            let row = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical()
                .id_salt("material-list")
                .auto_shrink([false, false])
                .show_rows(ui, row, choices.len(), |ui, range| {
                    for n in range {
                        let (j, v) = choices[n];
                        ui.horizontal(|ui| {
                            let [r, g, b] = v.value.color;
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(20., 20.), egui::Sense::hover());
                            ui.painter().rect_filled(
                                rect,
                                4.,
                                C::from(egui::Rgba::from_rgb(r, g, b)),
                            );
                            let row_button = ui
                                .add_sized(
                                    [ui.available_width(), row],
                                    egui::Button::new(format!(
                                        "{:02}    {}{}",
                                        j + 1,
                                        v.name,
                                        if v.changed { "  •" } else { "" }
                                    ))
                                    .selected(self.selected == j)
                                    .truncate(),
                                )
                                .on_hover_text(&v.name);
                            if row_button.hovered() {
                                self.hover_row = Some(j);
                            }
                            if row_button.clicked() {
                                self.select(Some(j));
                            }
                        });
                    }
                });
        });
    }

    fn editor(&mut self, ui: &mut Ui, e: &rayweft_material_api::Entry, enabled: bool, rt: bool) {
        // 多排参数保持完整的命中高度，只收紧行间距。
        ui.spacing_mut().item_spacing.y = 5.;
        let i = self.selected;
        if let Some(msg) = &self.error {
            ui.colored_label(C::LIGHT_RED, msg);
        } else if let Some(msg) = &self.status {
            ui.add(egui::Label::new(msg).truncate()).on_hover_text(msg);
        }
        if !rt {
            ui.colored_label(C::LIGHT_YELLOW, "预览模式 · 按 R 切换至光追");
        } else if !enabled {
            ui.colored_label(C::LIGHT_YELLOW, "正在对比原始材质 · 打开覆盖继续编辑");
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("撤销").clicked() {
                self.pending = Some(Edit::Undo);
            }
            if ui.button("重做").clicked() {
                self.pending = Some(Edit::Redo);
            }
            if ui.button("复制").clicked() {
                self.clipboard = Some(e.recipe.clone());
            }
            if ui
                .add_enabled(self.clipboard.is_some(), egui::Button::new("粘贴"))
                .clicked()
                && let Some(v) = &self.clipboard
            {
                self.pending = Some(Edit::Replace(i, Box::new(v.clone())));
            }
            ui.menu_button("还原", |ui| {
                if ui.button("还原当前").clicked() {
                    self.pending = Some(Edit::Reset(i));
                    ui.close();
                }
                ui.menu_button("全部还原…", |ui| {
                    if ui.button("确认还原全部材质").clicked() {
                        self.pending = Some(Edit::ResetAll);
                        ui.close();
                    }
                });
            });
        });
        // 窄工具窗放两行，防止页签最小文字宽度撑大滚动区，挤掉下面的滑块。
        let tabs = ["表面", "透射与涂层", "UV 映射", "高度置换"];
        let cols = if ui.available_width() < 360. { 2 } else { 4 };
        let available = ui.available_width() - ui.spacing().item_spacing.x * (cols - 1) as f32;
        for (row, labels) in tabs.chunks(cols).enumerate() {
            ui.horizontal(|ui| {
                for (col, label) in labels.iter().enumerate() {
                    let j = row * cols + col;
                    let share = if cols == 2 {
                        0.5
                    } else {
                        [0.18, 0.31, 0.25, 0.26][j]
                    };
                    if ui
                        .add_sized(
                            [available * share, 34.],
                            egui::Button::new(*label).selected(self.tab == j).truncate(),
                        )
                        .clicked()
                    {
                        self.tab = j;
                    }
                }
            });
        }
        ui.add_enabled_ui(enabled && rt, |ui| {
            let mut next = e.recipe.clone();
            let s = &mut next.settings;
            let mut dirty = false;
            ui.horizontal_wrapped(|ui| {
                if ui.available_width() < 312. {
                    ui.spacing_mut().button_padding.x = 5.;
                }
                ui.weak("预设");
                for name in ["哑光", "金属", "玻璃", "清漆", "灯带"] {
                    if ui.button(name).clicked() {
                        let base = s.base;
                        *s = Default::default();
                        s.base = base;
                        match name {
                            "金属" => {
                                s.metal = 1.;
                                s.rough = 0.2
                            }
                            "玻璃" => {
                                s.transmission = 1.;
                                s.thin = true;
                                s.rough = 0.03;
                            }
                            "清漆" => {
                                s.coat = 1.;
                                s.coat_rough = 0.09;
                            }
                            "灯带" => {
                                s.intensity = 12.;
                                s.emission = [1., 0.8, 0.55];
                            }
                            _ => s.rough = 0.88,
                        }
                    }
                }
            });
            if self.tab == 0 {
                card(ui, |ui| {
                    editor_title(ui, "表面属性");
                    let base = next.maps[0].clone();
                    for k in [0, 1, 2, 3, 7, 5] {
                        self.channel(ui, k, &mut next.maps[k], s, &mut dirty, base.as_ref());
                    }
                });
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        title(ui, "自发光");
                        let mut lit = s.intensity != 0.;
                        if ui
                            .checkbox(
                                &mut lit,
                                if s.intensity != 0. {
                                    "已开启"
                                } else {
                                    "已关闭"
                                },
                            )
                            .changed()
                        {
                            if lit {
                                s.light_up(*self.powers.get(&i).unwrap_or(&4.));
                            } else {
                                self.powers.insert(i, s.intensity);
                                s.intensity = 0.;
                            }
                        }
                    });
                    self.channel(ui, 4, &mut next.maps[4], s, &mut dirty, None);
                    ui.add(parameter(
                        "强度",
                        egui::Slider::new(&mut s.intensity, 0.0..=1e6)
                            .logarithmic(true)
                            .smallest_positive(0.01)
                            .max_decimals(3),
                        Ramp::Light,
                    ));
                    if s.intensity != 0. && s.emission == [0.; 3] {
                        ui.colored_label(C::LIGHT_YELLOW, "黑色不会发光");
                    }
                });
            }
            if self.tab == 1 {
                card(ui, |ui| {
                    editor_title(ui, "透射与涂层");
                    self.channel(ui, 6, &mut next.maps[6], s, &mut dirty, None);
                    ui.add(parameter(
                        "折射率 IOR",
                        egui::Slider::new(&mut s.ior, 1.0..=5.0),
                        Ramp::Amount,
                    ));
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut s.thin, "薄壁玻璃");
                        ui.checkbox(&mut s.double, "双面");
                    });
                    ui.add(parameter(
                        "清漆",
                        egui::Slider::new(&mut s.coat, 0.0..=1.0),
                        Ramp::Amount,
                    ));
                    ui.add(parameter(
                        "清漆粗糙度",
                        egui::Slider::new(&mut s.coat_rough, 0.0..=1.0),
                        Ramp::Amount,
                    ));
                    ui.add(parameter(
                        "Alpha 乘数",
                        egui::Slider::new(&mut s.base[3], 0.0..=1.0),
                        Ramp::Amount,
                    ));
                    ui.add(parameter(
                        "镂空阈值",
                        egui::Slider::new(&mut s.cutoff, 0.0..=1.0),
                        Ramp::Amount,
                    ));
                    ui.small("负阈值：连续透明；0：关闭裁切；正值：镂空。玻璃请用透射。");
                });
            }
            if self.tab == 2 {
                card(ui, |ui| {
                    editor_title(ui, "UV 与投影");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.linked, "锁定比例");
                        ui.checkbox(&mut s.planar, "世界盒式投影");
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("平铺");
                        for axis in 0..2 {
                            let old = s.repeat[axis];
                            if ui
                                .add(
                                    egui::DragValue::new(&mut s.repeat[axis])
                                        .speed(0.02)
                                        .prefix(["U ", "V "][axis]),
                                )
                                .changed()
                                && self.linked
                                && old.abs() > 1e-6
                            {
                                s.repeat[1 - axis] *= s.repeat[axis] / old;
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("偏移");
                        for axis in 0..2 {
                            ui.add(
                                egui::DragValue::new(&mut s.offset[axis])
                                    .speed(0.005)
                                    .prefix(["U ", "V "][axis]),
                            );
                        }
                    });
                    ui.add(parameter(
                        "旋转",
                        egui::Slider::new(&mut s.degrees, -180.0..=180.).suffix("°"),
                        Ramp::Amount,
                    ));
                    if ui.button("重置 UV").clicked() {
                        s.degrees = 0.;
                        s.offset = [0.; 2];
                        s.repeat = [1.; 2];
                        s.planar = false;
                    }
                });
            }
            if self.tab == 3 {
                card(ui, |ui| {
                    self.displacement(ui, &mut next.height_map, s, &mut dirty);
                });
            }
            if dirty || *s != e.recipe.settings {
                self.pending = Some(if ui.input(|v| v.pointer.primary_down()) {
                    Edit::Drag(i, self.gesture, Box::new(next))
                } else {
                    Edit::Replace(i, Box::new(next))
                });
            }
        });
    }
    /// 高度置换：默认关闭；显式高度源（基础色亮度或专用高度图）、幅度与细分。
    /// 只改文档配方，真正的细分与顶点移动由材质宿主在设置变化时一次性完成。
    fn displacement(
        &mut self,
        ui: &mut Ui,
        map: &mut Option<Arc<image::RgbaImage>>,
        s: &mut rayweft_material_api::Settings,
        dirty: &mut bool,
    ) {
        let i = self.selected;
        editor_title(ui, "高度置换");
        if let Some(note) = &self.height_note {
            ui.colored_label(C::LIGHT_YELLOW, note);
        }
        ui.horizontal_wrapped(|ui| {
            let mut on = s.height > 0.;
            if ui.checkbox(&mut on, "启用真实置换").changed() {
                if on {
                    s.height = self.heights.get(&i).copied().unwrap_or(0.02);
                } else {
                    self.heights.insert(i, s.height);
                    s.height = 0.;
                }
                *dirty = true;
            }
            ui.weak("移动三角面顶点，改轮廓、阴影与反射");
        });
        ui.add_enabled_ui(s.height > 0., |ui| {
            let (mut amplitude, mut refine) = self
                .height_drag
                .take()
                .filter(|(row, id, _, _)| (*row, *id) == (i, self.gesture))
                .map_or((s.height, s.height_refine), |(_, _, a, n)| (a, n));
            ui.add(parameter(
                "幅度",
                egui::Slider::new(&mut amplitude, 0.001..=0.5)
                    .clamping(egui::SliderClamping::Edits)
                    .logarithmic(true)
                    .suffix(" m")
                    .fixed_decimals(3),
                Ramp::Amount,
            ))
            .on_hover_text("峰谷总高度（米）：顶点沿法线位移 (高度 - 0.5) × 幅度");
            ui.add(parameter(
                "细分",
                egui::Slider::new(&mut refine, 0..=rayweft_material_api::MAX_REFINE).suffix(" 级"),
                Ramp::Amount,
            ))
            .on_hover_text("每条边分成 2^细分 段，松开滑块后应用到几何");
            if s.height > 0. && (amplitude, refine) != (s.height, s.height_refine) {
                if ui.input(|input| input.pointer.primary_down()) {
                    self.height_drag = Some((i, self.gesture, amplitude, refine));
                } else {
                    s.height = amplitude;
                    s.height_refine = refine;
                    self.heights.insert(i, amplitude);
                    *dirty = true;
                }
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .radio_value(&mut s.height_map, false, "基础色亮度")
                    .on_hover_text("取基础色贴图（或基础色常数）的亮度作为高度")
                    .changed()
                {
                    *dirty = true;
                }
                if ui
                    .radio_value(&mut s.height_map, true, "高度图 · 红通道")
                    .on_hover_text("专用高度图：越亮越高；未设高度图时退回基础色亮度")
                    .changed()
                {
                    *dirty = true;
                }
            });
            ui.horizontal(|ui| {
                let label = if map.is_some() {
                    "更换高度图…"
                } else {
                    "选择高度图…"
                };
                if ui.button(label).clicked() {
                    self.pending = Some(Edit::PickMap(i, rayweft_material_api::HEIGHT_SLOT));
                }
                if let Some(img) = map.as_ref() {
                    ui.small(format!("{} × {}", img.width(), img.height()));
                    if ui.button("移除").clicked() {
                        *map = None;
                        s.height_map = false;
                        *dirty = true;
                    }
                }
            });
            ui.small("每升一级，三角面数变为 4 倍。松开滑块后应用。");
        });
        ui.small(
            "真实移动三角面：轮廓、阴影与反射随之改变。支持本机网格几何与导入的静态 GLB/glTF 模型；程序化与实例化几何、世界盒式投影不置换，UV 接缝处可能开裂。",
        );
    }

    fn channel(
        &mut self,
        ui: &mut Ui,
        k: usize,
        map: &mut Option<Arc<image::RgbaImage>>,
        s: &mut rayweft_material_api::Settings,
        dirty: &mut bool,
        base: Option<&Arc<image::RgbaImage>>,
    ) {
        let i = self.selected;
        let ctx = ui.ctx().clone();
        ui.push_id(k, |ui| {
            ui.horizontal(|ui| {
                let label = rayweft_material_api::CHANNELS[k];
                let slot = &mut self.thumbs[k];
                let row = 36.;
                ui.spacing_mut().button_padding.x = 5.;
                let name = [
                    "基础色",
                    "法线",
                    "粗糙度",
                    "金属度",
                    "发光色",
                    "AO",
                    "透射",
                    "高光",
                ][k];
                let pick = if let Some(img) = map {
                    if slot
                        .as_ref()
                        .is_none_or(|(last, _)| !Arc::ptr_eq(last, img))
                    {
                        let thumb = image::imageops::resize(
                            img.as_ref(),
                            48,
                            48,
                            image::imageops::FilterType::Nearest,
                        );
                        let tex = ctx.load_texture(
                            label,
                            egui::ColorImage::from_rgba_unmultiplied([48, 48], thumb.as_raw()),
                            egui::TextureOptions::LINEAR,
                        );
                        *slot = Some((img.clone(), tex));
                    }
                    let id = slot.as_ref().unwrap().1.id();
                    ui.add_sized([36., row], egui::Button::image((id, egui::vec2(24., 24.))))
                        .on_hover_text(format!("{} × {} · 点击替换", img.width(), img.height()))
                        .clicked()
                } else {
                    *slot = None;
                    ui.add_sized([36., row], egui::Button::new("＋"))
                        .on_hover_text("添加贴图")
                        .clicked()
                };
                if pick {
                    self.pending = Some(Edit::PickMap(i, k));
                }
                if map.is_some()
                    && ui
                        .add_sized([30., row], egui::Button::new("×"))
                        .on_hover_text("移除贴图")
                        .clicked()
                {
                    *map = None;
                    *dirty = true;
                }
                if matches!(k, 0 | 4) {
                    ui.label(name).on_hover_text(label);
                }
                match k {
                    0 => {
                        let mut rgb = [s.base[0], s.base[1], s.base[2]];
                        if ui.color_edit_button_rgb(&mut rgb).changed() {
                            s.base[..3].copy_from_slice(&rgb);
                        }
                        ui.small("与贴图相乘");
                    }
                    4 => {
                        let mut rgb = s.emission;
                        if ui.color_edit_button_rgb(&mut rgb).changed() {
                            s.emission = rgb;
                            if s.intensity == 0. && rgb != [0.; 3] {
                                s.light_up(*self.powers.get(&i).unwrap_or(&4.));
                            }
                        }
                        ui.small("线性强度");
                    }
                    _ => {
                        let v = match k {
                            1 => &mut s.normal,
                            2 => &mut s.rough,
                            3 => &mut s.metal,
                            5 => &mut s.ao,
                            6 => &mut s.transmission,
                            _ => &mut s.spec,
                        };
                        let (range, ramp) = if k == 1 {
                            (-10.0..=10.0, Ramp::Normal)
                        } else {
                            (0.0..=1.0, Ramp::Amount)
                        };
                        ui.add(parameter(
                            name,
                            egui::Slider::new(v, range).fixed_decimals(3),
                            ramp,
                        ))
                        .on_hover_text(label);
                    }
                }
            });
            // 法线通道缺失时提供从基础色推断的入口；已有法线不受影响。
            if k == 1 && self.normals.controls(ui, base, map) {
                *dirty = true;
            }
        });
    }
}
