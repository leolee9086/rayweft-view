use rayweft_view::materials::{Edit, Layer};
#[derive(Default)]
pub struct MaterialPanel {
    pub open: bool,
    pub picking: bool,
    pub selected: usize,
    pub pending: Option<Edit>,
    pub error: Option<String>,
    filter: String,
}
impl MaterialPanel {
    pub fn show(&mut self, ctx: &egui::Context, layer: &Layer, rt: bool) {
        egui::Window::new("材质调节")
            .default_pos([14., 68.])
            .default_width(330.)
            .open(&mut self.open)
            .show(ctx, |ui| {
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
                egui::ScrollArea::vertical()
                    .max_height(155.)
                    .show(ui, |ui| {
                        for (i, e) in layer.entries.iter().enumerate() {
                            if !filter.is_empty() && !e.name.to_lowercase().contains(&filter) {
                                continue;
                            }
                            ui.horizontal(|ui| {
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(13., 13.),
                                    egui::Sense::hover(),
                                );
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
                                if e.original != e.value {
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
                ui.add_enabled_ui(enabled && rt, |ui| {
                    let mut next = e.value;
                    ui.horizontal(|ui| {
                        ui.label("底色 / 贴图染色");
                        ui.color_edit_button_rgb(&mut next.color);
                    });
                    ui.add(
                        egui::Slider::new(&mut next.roughness, 0.0..=1.)
                            .text("粗糙度")
                            .fixed_decimals(3),
                    );
                    ui.add(
                        egui::Slider::new(&mut next.metallic, 0.0..=1.)
                            .text("金属度")
                            .fixed_decimals(3),
                    );
                    ui.horizontal(|ui| {
                        if ui.button("还原当前").clicked() {
                            next = e.original;
                        }
                        if ui.button("全部还原").clicked() {
                            self.pending = Some(Edit::ResetAll);
                        }
                    });
                    if next != e.value {
                        self.pending = Some(Edit::Set(self.selected, next));
                    }
                });
                ui.small("影响使用该材质的所有实例 · 不写回源文件");
            });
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
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draws_material_controls_without_gpu() {
        let ctx = egui::Context::default();
        let mut world = bevy_ecs::world::World::new();
        rayweft_view::materials::Editor.attach(
            &mut world,
            vec![(
                threert_render::live::SurfaceId::World(0),
                threert_render::live::SurfaceFactors {
                    color: [1.; 3],
                    metallic: 0.,
                    roughness: 0.8,
                },
            )],
        );
        let mut panel = MaterialPanel {
            open: true,
            ..Default::default()
        };
        let output = ctx.run_ui(Default::default(), |root| {
            panel.show(root.ctx(), world.resource::<Layer>(), true)
        });
        assert!(!output.shapes.is_empty());
        assert!(panel.pending.is_none());
    }
}
