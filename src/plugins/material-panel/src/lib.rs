use cordis::{Context, Plugin, Service, service::ServicePublishError};
use rayweft_material_api::{Edit, Materials};
use std::sync::Arc;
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
    pub picking: bool,
    pub bucket:bool,
    pub hint:String,
    pub paint_hint:String,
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
}
use egui::{Color32 as C, Frame, Pos2, RichText as Text, Stroke, Ui, vec2};
const ACCENT: C = C::from_rgb(103, 220, 199);
const MUTED: C = C::from_rgb(158, 172, 189);
const CARD: C = C::from_rgb(39, 45, 55);
const INK: C = C::from_rgb(22, 26, 33);
fn card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(CARD)
        .corner_radius(9)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        });
}
fn title(ui: &mut Ui, text: &str) {
    ui.label(Text::new(text).size(14.).strong().color(ACCENT));
}
fn theme(ui: &mut Ui) {
    let v = ui.visuals_mut();
    *v = egui::Visuals::dark();
    v.override_text_color = Some(C::from_rgb(228, 234, 242));
    v.extreme_bg_color = INK;
    v.selection.bg_fill = C::from_rgb(36, 95, 94);
    v.selection.stroke = Stroke::new(1., ACCENT);
    v.hyperlink_color = ACCENT;
    v.widgets.inactive.weak_bg_fill = C::from_rgb(54, 62, 74);
    v.widgets.hovered.weak_bg_fill = C::from_rgb(67, 83, 96);
    v.widgets.hovered.bg_stroke = Stroke::new(1., ACCENT);
    v.widgets.active.bg_stroke = Stroke::new(1., ACCENT);
    ui.spacing_mut().interact_size = vec2(40., 25.);
    ui.spacing_mut().item_spacing = vec2(6., 7.);
    ui.spacing_mut().button_padding = vec2(7., 4.);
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
        egui::FontId::proportional(13.),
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
        let ctx = ui.ctx().clone();
        let Some(layer) = client.0.snapshot() else {
            ui.label("当前文档尚无可用的材质层");
            self.cancel();
            return;
        };
        if self.document != Some(layer.document) {
            self.document = Some(layer.document);
            // 首帧可能晚于第一次取材。新文档由宿主创建默认面板，不能在此覆盖取材结果。
            if self.selected >= layer.entries.len() {
                self.selected = 0;
            }
            self.powers.clear();
            self.thumbs = Default::default();
        }
        if !self.open {
            self.cancel();
            return;
        }
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.gesture = self.gesture.wrapping_add(1);
        }
let height=(ui.available_height()-54.).max(150.);
egui::ScrollArea::horizontal().show(ui,|ui|{
                theme(ui);
                Frame::new()
                    .fill(INK)
                    .corner_radius(13)
                    .inner_margin(12)
                    .stroke(Stroke::new(1., C::from_rgb(66, 76, 90)))
                    .show(ui, |ui| {
                        ui.set_width(340.);
                        ui.spacing_mut().slider_width = 130.;
                        ui.horizontal(|ui| {
                            ui.label(Text::new("材质").size(19.).strong());
                            ui.colored_label(MUTED, format!("/  {}", layer.entries.len()));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("×").on_hover_text("关闭检查器").clicked() {
                                        self.open = false;
                                        self.cancel();
                                    }
                                    ui.menu_button("保存与导入", |ui| {
                                        ui.set_min_width(175.);
                                        title(ui, "保存模型及材质");
                                        for (label, cmd) in [
                                            ("USDC  ·  二进制工程", Edit::SaveModel),
                                            ("USDZ  ·  单文件交付", Edit::ExportBundle),
                                            ("USDA  ·  文本场景", Edit::ExportText),
                                            (
                                                "保存材质  ·  MaterialX",
                                                Edit::SaveMaterial(self.selected),
                                            ),
                                            (
                                                "载入材质  ·  MaterialX",
                                                Edit::LoadMaterial(self.selected),
                                            ),
                                        ] {
                                            if ui.button(label).clicked() {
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
                                },
                            );
                        });
                        if layer.entries.is_empty() {
                            ui.label("没有可编辑材质");
                            return;
                        }
                        let i = self.selected.min(layer.entries.len() - 1);
                        let e = &layer.entries[i];
                        ui.horizontal(|ui| {
                            let btn = ui.add_sized(
                                [106., 34.],
                                egui::Button::new(if self.picking {
                                    "       取材中"
                                } else {
                                    "       吸取材质"
                                })
                                .selected(self.picking),
                            );
                            let btn=btn.on_hover_text("吸取表面材质。临时切换到油漆桶后，当前材质会覆盖命中的材质槽，共享该槽的面同步变化，可撤销。");
                            pipette(ui.painter(), btn.rect.left_center() + vec2(9., 9.), ACCENT);
                            if btn.clicked() {
                                if self.picking { self.cancel(); } else { self.picking = true; }
                                self.miss = false;
                                self.browse = false;
                            }
                            let [r, g, b] = e.value.color;
                            let color = C::from(egui::Rgba::from_rgb(r, g, b));
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(26., 26.), egui::Sense::hover());
                            ui.painter().rect_filled(rect, 6., color);
                            if ui
                                .add_sized(
                                    [190., 34.],
                                    egui::Button::new(format!(
                                        "{}{}  +",
                                        if e.changed { "•  " } else { "" },
                                        e.name
                                    ))
                                    .truncate(),
                                )
                                .on_hover_text(format!("#{}  {} · 切换材质", i + 1, e.name))
                                .clicked()
                            {
                                self.browse = !self.browse;
                                self.cancel();
                            }
                        });
                        let top = ui.cursor().top();
                        let remaining = (height - (top - ui.min_rect().top())).max(64.);
                        if self.browse {
                            card(ui, |ui| {
                                let input = ui.add(
                                    egui::TextEdit::singleline(&mut self.filter)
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
                                        q.is_empty()
                                            || v.name.to_lowercase().contains(&q)
                                            || (j + 1).to_string() == q
                                    })
                                    .collect();
                                if choices.is_empty() {
                                    ui.label("未找到匹配材质");
                                }
                                egui::ScrollArea::vertical()
                                    .max_height((remaining - 75.).max(44.))
                                    .show_rows(ui, 27., choices.len(), |ui, range| {
                                        for n in range {
                                            let (j, v) = choices[n];
                                            ui.horizontal(|ui| {
                                                let [r, g, b] = v.value.color;
                                                let (rect, _) = ui.allocate_exact_size(
                                                    vec2(20., 20.),
                                                    egui::Sense::hover(),
                                                );
                                                ui.painter().rect_filled(
                                                    rect,
                                                    4.,
                                                    C::from(egui::Rgba::from_rgb(r, g, b)),
                                                );
                                                if ui
                                                    .add_sized(
                                                        [278., 27.],
                                                        egui::Button::new(format!(
                                                            "{:02}    {}{}",
                                                            j + 1,
                                                            v.name,
                                                            if v.changed { "  •" } else { "" }
                                                        ))
                                                        .selected(i == j)
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(&v.name)
                                                    .clicked()
                                                {
                                                    self.select(Some(j));
                                                }
                                            });
                                        }
                                    });
                            });
                            return;
                        }
                        egui::ScrollArea::vertical()
                            .id_salt(("editor", self.tab))
                            .max_height(remaining)
                            .show(ui, |ui| {
                                ui.set_width(326.);
                                if let Some(msg) = &self.error {
                                    ui.colored_label(C::LIGHT_RED, msg);
                                } else if let Some(msg) = &self.status {
                                    ui.add(egui::Label::new(msg).truncate()).on_hover_text(msg);
                                }
                                if !rt {
                                    ui.colored_label(C::LIGHT_YELLOW, "预览模式 · 按 R 切换至光追");
                                } else if !layer.enabled {
                                    ui.colored_label(
                                        C::LIGHT_YELLOW,
                                        "正在对比原始材质 · 打开覆盖继续编辑",
                                    );
                                }
                                ui.horizontal(|ui| {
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
                                        .add_enabled(
                                            self.clipboard.is_some(),
                                            egui::Button::new("粘贴"),
                                        )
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
                                ui.horizontal(|ui| {
                                    for (j, label) in
                                        ["表面", "透射与涂层", "UV 映射"].iter().enumerate()
                                    {
                                        if ui
                                            .add_sized(
                                                [103., 28.],
                                                egui::Button::new(*label).selected(self.tab == j),
                                            )
                                            .clicked()
                                        {
                                            self.tab = j;
                                        }
                                    }
                                });
                                ui.add_enabled_ui(layer.enabled && rt, |ui| {
                                    let mut next = e.recipe.clone();
                                    let s = &mut next.settings;
                                    let mut dirty = false;
                                    ui.horizontal(|ui| {
                                        ui.colored_label(MUTED, "预设");
                                        for name in ["哑光", "金属", "玻璃", "清漆", "灯带"]
                                        {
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
                                            title(ui, "表面属性");
                                            for k in [0, 1, 2, 3, 7, 5] {
                                                self.channel(
                                                    ui,
                                                    k,
                                                    &mut next.maps[k],
                                                    s,
                                                    &mut dirty,
                                                );
                                            }
                                        });
                                    }

                                    if self.tab == 0 {
                                        card(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                title(ui, "自发光");
                                                let mut lit = s.intensity > 0.;
                                                if ui
                                                    .checkbox(
                                                        &mut lit,
                                                        if s.intensity > 0. {
                                                            "已开启"
                                                        } else {
                                                            "已关闭"
                                                        },
                                                    )
                                                    .changed()
                                                {
                                                    if lit {
                                                        s.light_up(
                                                            *self.powers.get(&i).unwrap_or(&4.),
                                                        );
                                                    } else {
                                                        self.powers.insert(i, s.intensity);
                                                        s.intensity = 0.;
                                                    }
                                                }
                                            });
                                            self.channel(ui, 4, &mut next.maps[4], s, &mut dirty);
                                            ui.horizontal(|ui| {
                                                ui.label("强度");
                                                ui.spacing_mut().slider_width = 175.;
                                                ui.add(
                                                    egui::Slider::new(&mut s.intensity, 0.0..=1e6)
                                                        .logarithmic(true)
                                                        .smallest_positive(0.01)
                                                        .max_decimals(3),
                                                );
                                            });
                                            if s.intensity > 0. && s.emission == [0.; 3] {
                                                ui.colored_label(C::LIGHT_YELLOW, "黑色不会发光");
                                            }
                                        });
                                    }
                                    if self.tab == 1 {
                                        card(ui, |ui| {
                                            title(ui, "透射与涂层");
                                            self.channel(ui, 6, &mut next.maps[6], s, &mut dirty);
                                            ui.add(
                                                egui::Slider::new(&mut s.ior, 1.0..=5.0)
                                                    .text("折射率 IOR"),
                                            );
                                            ui.horizontal(|ui| {
                                                ui.checkbox(&mut s.thin, "薄壁玻璃");
                                                ui.checkbox(&mut s.double, "双面");
                                            });
                                            ui.add(
                                                egui::Slider::new(&mut s.coat, 0.0..=1.0)
                                                    .text("清漆"),
                                            );
                                            ui.add(
                                                egui::Slider::new(&mut s.coat_rough, 0.0..=1.0)
                                                    .text("清漆粗糙度"),
                                            );
                                            ui.add(
                                                egui::Slider::new(&mut s.base[3], 0.0..=1.0)
                                                    .text("Alpha 乘数"),
                                            );
                                            ui.add(
                                                egui::Slider::new(&mut s.cutoff, 0.0..=1.0)
                                                    .text("镂空阈值"),
                                            );
                                            ui.small("阈值 0 关闭裁切；透明玻璃请使用透射。");
                                        });
                                    }
                                    if self.tab == 2 {
                                        card(ui, |ui| {
                                            title(ui, "UV 与投影");
                                            ui.horizontal(|ui| {
                                                ui.checkbox(&mut self.linked, "锁定比例");
                                                ui.checkbox(&mut s.planar, "世界盒式投影");
                                            });
                                            ui.horizontal(|ui| {
                                                ui.label("平铺");
                                                for axis in 0..2 {
                                                    let old = s.repeat[axis];
                                                    if ui
                                                        .add(
                                                            egui::DragValue::new(
                                                                &mut s.repeat[axis],
                                                            )
                                                            .speed(0.02)
                                                            .range(-10000.0..=10000.)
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
                                            ui.horizontal(|ui| {
                                                ui.label("偏移");
                                                for axis in 0..2 {
                                                    ui.add(
                                                        egui::DragValue::new(&mut s.offset[axis])
                                                            .speed(0.005)
                                                            .prefix(["U ", "V "][axis]),
                                                    );
                                                }
                                            });
                                            ui.add(
                                                egui::Slider::new(&mut s.degrees, -180.0..=180.)
                                                    .text("旋转 °"),
                                            );
                                            if ui.button("重置 UV").clicked() {
                                                s.degrees = 0.;
                                                s.offset = [0.; 2];
                                                s.repeat = [1.; 2];
                                                s.planar = false;
                                            }
                                        });
                                    }
                                    if dirty || *s != e.recipe.settings {
                                        self.pending =
                                            Some(if ctx.input(|v| v.pointer.primary_down()) {
                                                Edit::Drag(i, self.gesture, Box::new(next))
                                            } else {
                                                Edit::Replace(i, Box::new(next))
                                            });
                                    }
                                });
                                ui.colored_label(MUTED, "共享材质 · 修改应用于全部关联实例");
                            });
                    });
            });
        if let Some(edit) = self.pending.take() {
            self.error = client
                .0
                .submit(layer.document, edit)
                .err()
                .map(|e| e.to_string());
        }
    }
    fn channel(
        &mut self,
        ui: &mut Ui,
        k: usize,
        map: &mut Option<Arc<image::RgbaImage>>,
        s: &mut rayweft_material_api::Settings,
        dirty: &mut bool,
    ) {
        let i = self.selected;
        let ctx = ui.ctx().clone();
        ui.push_id(k, |ui| {
            ui.horizontal(|ui| {
                let label = rayweft_material_api::CHANNELS[k];
                let slot = &mut self.thumbs[k];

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
                    ui.add(egui::Button::image((id, egui::vec2(28., 28.))))
                        .on_hover_text(format!("{} × {} · 点击替换", img.width(), img.height()))
                        .clicked()
                } else {
                    *slot = None;
                    ui.add_sized([36., 30.], egui::Button::new("＋"))
                        .on_hover_text("添加贴图")
                        .clicked()
                };
                if pick {
                    self.pending = Some(Edit::PickMap(i, k));
                }
                if ui
                    .add_enabled(map.is_some(), egui::Button::new("×"))
                    .on_hover_text("移除贴图")
                    .clicked()
                {
                    *map = None;
                    *dirty = true;
                }
                ui.add_sized(
                    [65., 24.],
                    egui::Label::new(
                        [
                            "基础色",
                            "法线",
                            "粗糙度",
                            "金属度",
                            "发光色",
                            "AO",
                            "透射",
                            "高光",
                        ][k],
                    ),
                )
                .on_hover_text(label);
                ui.spacing_mut().slider_width = 94.;
                match k {
                    0 => {
                        let mut rgb = [s.base[0], s.base[1], s.base[2]];
                        if ui.color_edit_button_rgb(&mut rgb).changed() {
                            s.base[..3].copy_from_slice(&rgb);
                        }
                        ui.small("与贴图相乘");
                    }
                    4 => {
                        if ui.color_edit_button_rgb(&mut s.emission).changed()
                            && s.intensity == 0.
                            && s.emission != [0.; 3]
                        {
                            s.light_up(*self.powers.get(&i).unwrap_or(&4.));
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
                        ui.add(
                            egui::Slider::new(v, if k == 1 { -10.0..=10.0 } else { 0.0..=1.0 })
                                .fixed_decimals(3),
                        );
                    }
                }
            });
        });
    }
}
