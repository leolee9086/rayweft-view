//! 候选是编辑器草稿。名单则是属于当前框、可撤销、精确到实例的文档状态。
use super::{Action, Controls, Edit, Entity, Marked, Targets, World};
use rayweft_view::{
    clipping::Filter,
    hierarchy::Trees,
    preview::outline::{Ink, descendants},
};
use std::{collections::HashSet, sync::Arc};

pub(crate) type Instances = Arc<HashSet<Entity>>;

#[derive(Default)]
pub(super) struct Lists {
    revision: Option<u64>,
    candidates: Instances,
    included: Instances,
    excluded: Instances,
    ink: Ink,
}

impl Lists {
    pub(super) fn sync(&mut self, filter: &Filter) {
        // 同一实例可同时出现在两表，排除优先。包含提示只画真正生效的白名单。
        self.included = Arc::new(
            filter
                .include
                .iter()
                .flatten()
                .copied()
                .filter(|id| !filter.exclude.contains(id))
                .collect(),
        );
        self.excluded = Arc::new(filter.exclude.clone());
        self.choose();
    }

    fn choose(&mut self) {
        if !self.current().1.is_empty() {
            return;
        }
        self.ink = if !self.candidates.is_empty() {
            Ink::Candidate
        } else if !self.included.is_empty() {
            Ink::Include
        } else if !self.excluded.is_empty() {
            Ink::Exclude
        } else {
            Ink::Candidate
        };
    }

    fn current(&self) -> (Ink, &Instances) {
        match self.ink {
            Ink::Include => (Ink::Include, &self.included),
            Ink::Exclude => (Ink::Exclude, &self.excluded),
            _ => (Ink::Candidate, &self.candidates),
        }
    }
}

#[derive(Clone, Copy)]
enum Change {
    Add,
    Remove,
    Replace,
    Exclude,
    Restore,
    ReplaceExcluded,
    Unrestrict,
    Reset,
}

impl Change {
    fn apply(self, filter: &mut Filter, ids: &HashSet<Entity>) -> Ink {
        use Change::*;
        match self {
            Add | Replace => {
                // 缺省为全裁。首次明确指定对象即建立白名单，并解除这些对象的排除。
                if matches!(self, Replace) {
                    filter.include = None;
                }
                filter.include.get_or_insert_default().extend(ids);
                filter.exclude.retain(|id| !ids.contains(id));
                Ink::Include
            }
            Remove => {
                if let Some(set) = &mut filter.include {
                    set.retain(|id| !ids.contains(id));
                }
                Ink::Candidate
            }
            Exclude | ReplaceExcluded => {
                // 不从白名单删除：解除排除要能恢复原来的包含状态。
                if matches!(self, ReplaceExcluded) {
                    filter.exclude.clear();
                }
                filter.exclude.extend(ids);
                Ink::Exclude
            }
            Restore => {
                filter.exclude.retain(|id| !ids.contains(id));
                Ink::Candidate
            }
            Unrestrict | Reset => {
                filter.include = None;
                if matches!(self, Reset) {
                    filter.exclude.clear();
                }
                Ink::Candidate
            }
        }
    }
}

impl Controls {
    pub(in crate::transform_panel) fn invalidate_marks(&mut self) {
        self.lists.revision = None;
        self.lists.ink = Ink::Candidate;
    }

    pub(in crate::transform_panel) fn prepare(
        &mut self,
        trees: &Trees,
        w: &mut World,
        marked: &Marked,
    ) {
        let revision = trees.revision(w);
        if self.world != w.id() || self.lists.revision == Some(revision) {
            return;
        }
        let roots: Vec<_> = marked
            .iter()
            .filter_map(|key| Entity::try_from_bits(key.parse().ok()?))
            .collect();
        self.lists.candidates = if roots.is_empty() {
            Default::default()
        } else {
            Arc::new(descendants(trees.get(w), &roots))
        };
        self.lists.revision = Some(revision);
        self.lists.choose();
    }

    pub(in crate::transform_panel) fn hint(
        &self,
        w: &World,
        active: Entity,
    ) -> Option<(Ink, &Instances)> {
        (self.world == w.id() && self.id == active).then(|| self.lists.current())
    }

    pub(super) fn targets(
        &mut self,
        ui: &mut egui::Ui,
        marked: &Marked,
        pending: &mut Option<Action>,
        viewport: bool,
    ) -> bool {
        use Change::*;
        let filter = &self.saved.filter;
        let lists = &mut self.lists;
        let old = lists.ink;
        ui.separator();
        ui.strong("裁剪模型");
        let scope = match &filter.include {
            None => "默认全部".to_owned(),
            Some(ids) if ids.is_empty() => "包含为空 · 不裁任何模型".to_owned(),
            Some(ids) => format!("包含 {} · 有效 {}", ids.len(), lists.included.len()),
        };
        ui.label(format!("{scope} · 排除 {}", lists.excluded.len()));
        ui.small(if viewport {
            "在实体树右侧选择裁剪候选，组合会展开到网格。点名称切换属性。"
        } else {
            "在实体树选择裁剪候选。切换主选不会改变此框。"
        });
        let ids = &lists.candidates;
        let any = !ids.is_empty();
        ui.label(format!(
            "已选候选 {} 项 · {} 个模型实例",
            marked.len(),
            ids.len()
        ));
        if !marked.is_empty() && !any {
            ui.weak("所选候选下没有可用网格。");
        }
        let mut change = None;
        let mut button = |ui: &mut egui::Ui, action, enabled, label, help| {
            if ui
                .add_enabled(enabled, egui::Button::new(label))
                .on_hover_text(help)
                .clicked()
            {
                change = Some(action);
            }
        };
        ui.horizontal_wrapped(|ui| {
            button(
                ui,
                Add,
                any,
                "添加包含",
                "首次添加改为只裁所选候选；以后追加。解除这些候选的排除。",
            );
            button(
                ui,
                Remove,
                any && filter.include.is_some(),
                "移出包含",
                "从包含表移除所选候选；移完后一个也不裁。",
            );
            button(
                ui,
                Replace,
                any,
                "替换包含",
                "只包含此次选择的候选模型，解除这些候选的排除。",
            );
        });
        ui.horizontal_wrapped(|ui| {
            button(
                ui,
                Exclude,
                any,
                "添加排除",
                "把所选候选追加到排除表；优先于包含。",
            );
            button(
                ui,
                Restore,
                any && !filter.exclude.is_empty(),
                "解除排除",
                "从排除表移除所选候选，按原包含范围裁剪。",
            );
            button(
                ui,
                ReplaceExcluded,
                any,
                "替换排除",
                "只排除此次选择的候选模型，保留包含范围。",
            );
        });
        ui.horizontal_wrapped(|ui| {
            button(
                ui,
                Unrestrict,
                filter.include.is_some(),
                "取消包含限制",
                "裁剪全部模型，但保留排除表。",
            );
            button(
                ui,
                Reset,
                filter.include.is_some() || !filter.exclude.is_empty(),
                "恢复全部",
                "同时撤销包含限制与所有排除。",
            );
        });
        if viewport {
            ui.horizontal_wrapped(|ui| {
                ui.label("描边");
                for (ink, name, color, enabled) in [
                    (Ink::Candidate, "候选", egui::Color32::LIGHT_BLUE, any),
                    (
                        Ink::Include,
                        "包含",
                        egui::Color32::from_rgb(82, 226, 154),
                        !lists.included.is_empty(),
                    ),
                    (
                        Ink::Exclude,
                        "排除",
                        egui::Color32::from_rgb(255, 124, 201),
                        !lists.excluded.is_empty(),
                    ),
                ] {
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.selectable_value(
                            &mut lists.ink,
                            ink,
                            egui::RichText::new(name).color(color),
                        );
                    });
                }
            });
        }
        if let Some(change) = change {
            let mut next = filter.as_ref().clone();
            lists.ink = change.apply(&mut next, ids);
            if next != **filter {
                *pending = Some(self.change(Edit {
                    filter: Some(Targets::snapshot(&next)),
                    ..Default::default()
                }));
            }
        }
        self.lists.ink != old
    }
}
