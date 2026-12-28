//! 主视口选择导航。绘制只有投影的只读借用；只有控制器执行成功后才显示新状态。
use crate::selection_scope::{Preferences, Setting};
use egui::{Color32, TextStyle};
use rayweft_view::hierarchy::SelectionMode;
use std::sync::Arc;

const ROOT: &str = "根";
const FOLD: &str = "…";

/// 控件产生、由接线方消费的一次性意图。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Request {
    /// 切换选择模式。
    Mode(SelectionMode),
    /// 退回到指定长度的路径并选中刚离开的组合（0 为根）。
    Leave(usize),
    Setting(Setting),
}

/// 仅供面板绘制。命中、文档激活、渲染和命令都不读取此投影。
#[derive(Default)]
pub(crate) struct Projection {
    pub mode: SelectionMode,
    pub options: Preferences,
    pub path: Vec<Arc<str>>,
    /// 只用于省略未变路径的字符串投影，不参与命中或编辑。
    pub stamp: Option<(u64, u64, SelectionMode, Option<bevy_ecs::entity::Entity>)>,
    pub error: Option<Arc<str>>,
}

#[derive(Default)]
pub(crate) struct Controls {
    pub projection: Projection,
    request: Option<Request>,
}

impl Controls {
    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    pub fn toolbar(&mut self, ui: &mut egui::Ui) {
        if let Some(request) = self.projection.draw(ui) {
            self.request = Some(request);
        }
    }
}

impl Projection {
    fn draw(&self, ui: &mut egui::Ui) -> Option<Request> {
        let mut request = None;
        ui.separator();
        ui.weak("选择");
        for (mode, label, hint) in [
            (SelectionMode::Direct, "直接", "点击对象即选中它本身"),
            (
                SelectionMode::Hierarchical,
                "层次",
                "只在当前范围内选择；双击组合进入下一层",
            ),
        ] {
            let active = self.mode == mode;
            if ui
                .selectable_label(active, label)
                .on_hover_text(hint)
                .clicked()
                && !active
            {
                request = Some(Request::Mode(mode));
            }
        }
        if self.mode == SelectionMode::Hierarchical {
            let response = ui
                .add_enabled(!self.path.is_empty(), egui::Button::new("退出一级"))
                .on_hover_text("回到上一层组合，并选中刚离开的组合")
                .on_disabled_hover_text("已在根范围");
            if response.clicked() {
                request = Some(Request::Leave(self.path.len() - 1));
            }
            if self.options.show_path {
                request = self.breadcrumb(ui).or(request);
            }
        }
        self.settings_menu(ui).map(Request::Setting).or(request)
    }

    fn crumb(&self, index: usize) -> &str {
        if index == 0 {
            ROOT
        } else {
            &self.path[index - 1]
        }
    }

    /// `根 / 一层 / 二层 / 当前`。祖先可点击回到那一层；整行放不下时把中间层收进“…”菜单。
    fn breadcrumb(&self, ui: &mut egui::Ui) -> Option<Request> {
        let depth = self.path.len();
        if depth == 0 {
            ui.strong(ROOT).on_hover_text("当前在根范围");
            return None;
        }
        let style = ui.style().clone();
        let font = TextStyle::Button.resolve(&style);
        let gap = style.spacing.item_spacing.x;
        let width = |ui: &egui::Ui, text: &str| -> f32 {
            ui.painter()
                .layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
        };
        // 链接和分隔符没有按钮内边距，每个都留一个间距作余量；放不下一整行才折叠。
        let mut full = 0.0;
        for index in 0..=depth {
            full += width(ui, self.crumb(index)) + gap;
            if index > 0 {
                full += width(ui, "/") + gap;
            }
        }
        let mut request = None;
        if full <= ui.max_rect().width() {
            for index in 0..=depth {
                if index > 0 {
                    ui.weak("/");
                }
                if index == depth {
                    ui.strong(self.crumb(index)).on_hover_text("当前范围");
                } else {
                    let hint = if index == 0 {
                        "回到根范围"
                    } else {
                        "回到这一层，并选中刚离开的组合"
                    };
                    if ui.link(self.crumb(index)).on_hover_text(hint).clicked() {
                        request = Some(Request::Leave(index));
                    }
                }
            }
        } else {
            ui.menu_button(FOLD, |ui| {
                ui.set_min_width(160.0);
                for index in 0..depth {
                    if ui.link(self.crumb(index)).clicked() {
                        request = Some(Request::Leave(index));
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("放不下的上级组合");
            ui.weak("/");
            ui.strong(self.crumb(depth)).on_hover_text("当前范围");
        }
        request
    }

    /// 交互设置成组放在一个菜单里；窄屏不占工具栏的横向空间。
    fn settings_menu(&self, ui: &mut egui::Ui) -> Option<Setting> {
        // egui 需要 &mut 值；编辑临时副本，未提交的请求不改变投影。
        let mut draft = self.options;
        let mut change = None;
        ui.menu_button("选择设置", |ui| {
            ui.set_min_width(236.0);
            ui.strong("选择交互");
            if ui
                .checkbox(&mut draft.show_path, "显示路径面包屑")
                .on_hover_text("在导航控件旁显示当前进入路径")
                .changed()
            {
                change = Some(Setting::ShowPath(draft.show_path));
            }
            if ui
                .checkbox(&mut draft.show_frame, "显示当前范围虚线框")
                .on_hover_text("层次模式下进入组合后出现")
                .changed()
            {
                change = Some(Setting::ShowFrame(draft.show_frame));
            }
            if ui.checkbox(&mut draft.fade, "淡化范围外对象").changed() {
                change = Some(Setting::Fade(draft.fade));
            }
            if ui
                .add_enabled(
                    draft.fade,
                    egui::Slider::new(&mut draft.fade_amount, 0.0..=1.0)
                        .text("淡化程度")
                        .fixed_decimals(2),
                )
                .on_hover_text("0 为不淡化，1 为完全覆盖")
                .changed()
            {
                change = Some(Setting::FadeAmount(draft.fade_amount));
            }
            if ui
                .checkbox(&mut draft.outside_exit, "双击范围外退出一级")
                .on_hover_text("层次模式中双击当前范围之外的对象或空白处，退出一级")
                .changed()
            {
                change = Some(Setting::OutsideExit(draft.outside_exit));
            }
            ui.small("偏好只保存在本机设置目录，不写入模型。");
            if let Some(error) = &self.error {
                ui.colored_label(Color32::LIGHT_RED, error.as_ref());
            }
        });
        change
    }
}

#[cfg(test)]
#[path = "../tests/unit/selection_ui.rs"]
mod tests;
