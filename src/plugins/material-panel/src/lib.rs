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
    pub selected: usize,
    pending: Option<Edit>,
    pub error: Option<String>,
    filter: String,
    linked: bool,
    clipboard: Option<rayweft_material_api::Recipe>,
    thumbs: [Option<(Arc<image::RgbaImage>, egui::TextureHandle)>; 8],
}
impl MaterialPanel {
    pub fn show(&mut self, ctx: &egui::Context, client: &PanelClient, rt: bool) {
        let Some(layer) = client.0.snapshot() else {
            return;
        };
        egui::Window::new("材质调节")
            .default_pos([14., 68.])
            .default_width(364.)
            .default_height(595.)
            .vscroll(true)
            .open(&mut self.open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.menu_button("保存模型及材质 ▾", |ui| {
                        for (label, cmd) in [
                            ("USDC · 二进制工程", Edit::SaveModel),
                            ("USDZ · 单文件交付", Edit::ExportBundle),
                            ("USDA · 文本场景", Edit::ExportText),
                        ] {
                            if ui.button(label).clicked() {
                                self.pending = Some(cmd);
                                ui.close();
                            }
                        }
                    });
                    if ui.button("保存材质…").clicked() {
                        self.pending = Some(Edit::SaveMaterial(self.selected));
                    }
                    if ui.button("载入材质…").clicked() {
                        self.pending = Some(Edit::LoadMaterial(self.selected));
                    }
                });
                if let Some(status) = &self.status {
                    ui.small(status);
                }
                let mut enabled = layer.enabled;
                if ui.checkbox(&mut enabled, "启用材质覆盖").changed() {
                    self.pending = Some(Edit::Enable(enabled));
                }
                if !rt {
                    ui.label("按 R 返回光追查看调整效果");
                }
                if let Some(msg) = &self.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, msg);
                }
                if layer.entries.is_empty() {
                    ui.label("当前模型没有可编辑材质");
                    return;
                }
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            self.picking,
                            if self.picking {
                                "请点击模型表面"
                            } else {
                                "吸取材质"
                            },
                        )
                        .clicked()
                    {
                        self.picking = !self.picking;
                    }
                    ui.label(format!("共 {} 项", layer.entries.len()));
                });
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("按名称或编号筛选"));
                let filter = self.filter.to_lowercase();
                egui::ScrollArea::vertical().max_height(92.).show(ui, |ui| {
                    for (i, e) in layer.entries.iter().enumerate() {
                        if !filter.is_empty() && !e.name.to_lowercase().contains(&filter) {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(13., 13.), egui::Sense::hover());
                            let [r, g, b] = e.value.color;
                            ui.painter().rect_filled(
                                rect,
                                2.,
                                egui::Color32::from(egui::Rgba::from_rgb(r, g, b)),
                            );
                            if ui.selectable_label(self.selected == i, &e.name).clicked() {
                                self.selected = i;
                                self.picking = false;
                            }
                            if e.changed {
                                ui.small("已调");
                            }
                        });
                    }
                });
                ui.separator();
                let Some(e) = layer.entries.get(self.selected) else {
                    return;
                };
                ui.strong(&e.name);
                let i = self.selected;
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
                        .add_enabled(self.clipboard.is_some(), egui::Button::new("粘贴"))
                        .clicked()
                        && let Some(r) = &self.clipboard
                    {
                        self.pending = Some(Edit::Replace(i, Box::new(r.clone())));
                    }
                    if ui.button("还原当前").clicked() {
                        self.pending = Some(Edit::Reset(i));
                    }
                    if ui.button("全部还原").clicked() {
                        self.pending = Some(Edit::ResetAll);
                    }
                });
                ui.add_enabled_ui(enabled && rt, |ui| {
                    let mut next = e.recipe.clone();
                    let s = &mut next.settings;
                    let mut dirty = false;
                    ui.horizontal_wrapped(|ui| {
                        ui.label("材质模板");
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
                    ui.separator();
                    ui.strong("表面与贴图");
                    for k in [0usize, 1, 7, 2, 3, 5, 4, 6] {
                        ui.push_id(k, |ui| {
                            ui.horizontal(|ui| {
                                let label = rayweft_material_api::CHANNELS[k];
                                let slot = &mut self.thumbs[k];
                                let map = &next.maps[k];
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
                                            egui::ColorImage::from_rgba_unmultiplied(
                                                [48, 48],
                                                thumb.as_raw(),
                                            ),
                                            egui::TextureOptions::LINEAR,
                                        );
                                        *slot = Some((img.clone(), tex));
                                    }
                                    let id = slot.as_ref().unwrap().1.id();
                                    ui.add(egui::Button::image((id, egui::vec2(28., 28.))))
                                        .on_hover_text(format!(
                                            "{} × {} · 点击替换",
                                            img.width(),
                                            img.height()
                                        ))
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
                                    next.maps[k] = None;
                                    dirty = true;
                                }
                                ui.spacing_mut().slider_width = 105.;
                                match k {
                                    0 => {
                                        let mut rgb = [s.base[0], s.base[1], s.base[2]];
                                        ui.color_edit_button_rgb(&mut rgb);
                                        s.base[..3].copy_from_slice(&rgb);
                                        ui.label("基础色 · 与贴图相乘");
                                    }
                                    4 => {
                                        ui.color_edit_button_rgb(&mut s.emission);
                                        ui.add(
                                            egui::DragValue::new(&mut s.intensity)
                                                .speed(0.05)
                                                .range(0.0..=100000.)
                                                .prefix("自发光 "),
                                        );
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
                                            egui::Slider::new(
                                                v,
                                                if k == 1 { -3.0..=3.0 } else { 0.0..=1.0 },
                                            )
                                            .text(label)
                                            .fixed_decimals(3),
                                        );
                                    }
                                }
                            });
                        });
                    }
                    ui.collapsing("折射、清漆与镂空", |ui| {
                        ui.add(egui::Slider::new(&mut s.ior, 1.0..=3.0).text("折射率 IOR"));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut s.thin, "薄壁玻璃");
                            ui.checkbox(&mut s.double, "双面");
                        });
                        ui.add(egui::Slider::new(&mut s.coat, 0.0..=1.0).text("清漆"));
                        ui.add(egui::Slider::new(&mut s.coat_rough, 0.0..=1.0).text("清漆粗糙度"));
                        ui.add(egui::Slider::new(&mut s.base[3], 0.0..=1.0).text("Alpha 乘数"));
                        ui.add(egui::Slider::new(&mut s.cutoff, 0.0..=1.0).text("镂空阈值"));
                        ui.small("阈值 0 关闭裁切；透明玻璃请使用透射。");
                    });
                    egui::CollapsingHeader::new("UV 与投影")
                        .default_open(true)
                        .show(ui, |ui| {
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
                                            egui::DragValue::new(&mut s.repeat[axis])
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
                            ui.add(egui::Slider::new(&mut s.degrees, -180.0..=180.).text("旋转 °"));
                            if ui.button("重置 UV").clicked() {
                                s.degrees = 0.;
                                s.offset = [0.; 2];
                                s.repeat = [1.; 2];
                                s.planar = false;
                            }
                        });
                    if dirty || *s != e.recipe.settings {
                        self.pending = Some(Edit::Replace(i, Box::new(next)));
                    }
                });
                ui.small("影响使用该材质的所有实例 · 不写回源文件");
            });
        if let Some(edit) = self.pending.take() {
            self.error = client
                .0
                .submit(layer.document, edit)
                .err()
                .map(|e| e.to_string());
        }
        if !self.open {
            self.picking = false;
        }
    }
    pub fn select(&mut self, index: Option<usize>) {
        self.picking = false;
        if let Some(i) = index {
            self.selected = i;
            self.filter.clear();
            self.error = None;
        } else {
            self.error = Some("未选中可编辑表面".into());
        }
    }
}
