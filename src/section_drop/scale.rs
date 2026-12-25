//! 确认框只保留已经验证的选择。取消、换文档或面板重建直接丢弃，不产生一次空历史。
use super::*;
use rayweft_view::clipping::section::{CheckedPat, PatEdit};

pub(super) enum ScaleAction {
    Apply(CheckedPat),
    Check(Arc<PatEdit>, f64),
    Cancel,
}

enum Choice {
    Dense {
        suggested: CheckedPat,
        original: Option<CheckedPat>,
    },
    Adjust {
        edit: Arc<PatEdit>,
        multiple: f64,
        manual: bool,
    },
}

pub(super) struct ScaleDialog {
    choice: Option<Choice>,
    pub action: Option<ScaleAction>,
}

impl ScaleDialog {
    pub fn adjust(edit: Arc<PatEdit>) -> Self {
        Self::adjustment(edit, false)
    }

    pub fn adjustment(edit: Arc<PatEdit>, manual: bool) -> Self {
        Self {
            choice: Some(Choice::Adjust {
                edit,
                multiple: 1.,
                manual,
            }),
            action: None,
        }
    }

    pub fn dense(suggested: CheckedPat, original: Option<CheckedPat>) -> Self {
        Self {
            choice: Some(Choice::Dense {
                suggested,
                original,
            }),
            action: None,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        let mut accept = false;
        let mut keep = false;
        let mut cancel = false;
        let modal = egui::Modal::new("section-pat-scale".into()).show(ctx, |ui| {
            ui.set_width(340.);
            match choice {
                Choice::Dense {
                    suggested,
                    original,
                } => {
                    ui.heading("PAT 图案过密");
                    let p = suggested.pattern();
                    ui.label(format!(
                        "「{}」的线条可能挤在一起。是否自动放大到 {:.5} 毫米／单位？",
                        p.name(),
                        p.unit_m() * 1000.
                    ));
                    if original.is_none() {
                        ui.label("原比例超出绘制上限或没有落笔，选“否”将取消本次放置。");
                    }
                    ui.small("以后可以点工具栏的“PAT 比例”，再点这个截面微调。");
                    ui.horizontal(|ui| {
                        accept = ui.button("是，自动缩放").clicked();
                        keep = ui
                            .button(if original.is_some() {
                                "否，保留原比例"
                            } else {
                                "否，不放置"
                            })
                            .clicked();
                        cancel = ui.button("取消").clicked();
                    });
                }
                Choice::Adjust {
                    edit,
                    multiple,
                    manual,
                } => {
                    if *manual {
                        ui.heading("PAT 图案过密");
                        ui.label("未找到能在此处绘制的推荐比例。请手动调整或取消，不会自动写入。 ");
                    } else {
                        ui.heading("调整 PAT 比例");
                    }
                    let p = edit.pattern();
                    ui.label(format!(
                        "「{}」当前 {:.5} 毫米／单位",
                        p.name(),
                        p.unit_m() * 1000.
                    ));
                    ui.horizontal(|ui| {
                        ui.label("相对当前");
                        ui.add(
                            egui::DragValue::new(multiple)
                                .speed(0.01)
                                .range(0.000001..=1_000_000.)
                                .max_decimals(6)
                                .suffix(" 倍"),
                        );
                        if ui.button("减半").clicked() {
                            *multiple = (*multiple * 0.5).max(0.000001);
                        }
                        if ui.button("加倍").clicked() {
                            *multiple = (*multiple * 2.).min(1_000_000.);
                        }
                    });
                    ui.label(format!(
                        "调整后 {:.5} 毫米／单位 · 倍数越大，线条越疏",
                        p.unit_m() * *multiple * 1000.
                    ));
                    ui.horizontal(|ui| {
                        accept = ui.button("应用比例").clicked();
                        cancel = ui.button("取消").clicked();
                    });
                }
            }
        });
        if cancel || modal.should_close() {
            self.action = Some(ScaleAction::Cancel);
            self.choice = None;
        } else if accept || keep {
            self.action = Some(match self.choice.take().unwrap() {
                Choice::Dense {
                    suggested,
                    original,
                } => {
                    if accept {
                        ScaleAction::Apply(suggested)
                    } else {
                        original.map_or(ScaleAction::Cancel, ScaleAction::Apply)
                    }
                }
                Choice::Adjust { edit, multiple, .. } => {
                    let unit = edit.pattern().unit_m() * multiple;
                    ScaleAction::Check(edit, unit)
                }
            });
        }
    }
}

impl Drag {
    pub(super) fn prepare_pat(
        &mut self,
        doc: &mut Document,
        view: View,
        input: Option<Arc<Pattern>>,
    ) -> Result<Arc<PatEdit>> {
        let preview = self.preview.take().context("没有选中截面")?;
        ensure!(preview.view == view, "机位或画幅已改变，请重新选取");
        self.stage = Stage::Compiling;
        preview
            .target
            .pat_edit(self.scene.take().context("仍在定位截面")?, doc, input)
    }
}
