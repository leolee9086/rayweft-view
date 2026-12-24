//! 个人配置只保存相对命令默认值的差异。命令卸载时保留个人选择，重装后再次生效。
#[cfg(test)]
#[path = "../../tests/unit/input/settings.rs"]
mod tests;
use super::*;
use anyhow::{Result, ensure};
use std::{collections::BTreeMap, fs, path::PathBuf};
pub(super) type Overrides = BTreeMap<String, Vec<Chord>>;
#[derive(Default)]
pub(super) struct Settings {
    path: PathBuf,
    overrides: Overrides,
    conflicts: Vec<Conflict>,
    filter: String,
    record: Option<Recorder>,
    message: String,
    detector: Detector,
    confirm_reset: bool,
    pending: bool,
}
struct Recorder {
    name: String,
    add: bool,
    candidate: Option<Chord>,
}
fn path() -> PathBuf {
    if let Some(dir) = std::env::var_os("RAYWEFT_CONFIG_DIR") {
        return PathBuf::from(dir).join("shortcuts.json");
    }
    std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|s| PathBuf::from(s).join(".config")))
        .map(|p| p.join("Rayweft").join("shortcuts.json"))
        .unwrap_or_default()
}
pub(super) struct Save {
    path: PathBuf,
    next: Overrides,
}
impl Save {
    pub(super) fn write(self) -> Result<Overrides> {
        rayweft_output::save_settings(&self.path, |f| {
            Ok(serde_json::to_writer_pretty(f, &self.next)?)
        })?;
        Ok(self.next)
    }
}

// 装卸插件与手动改键共用同一冲突规则。个人选择先于默认键；同级按稳定命令名，
// 不让本地化标题、注册时序或窗口的排序决定哪个处理器收到按键。
#[derive(Default)]
struct Resolution {
    keys: Vec<Vec<Chord>>,
    conflicts: Vec<Conflict>,
}
#[derive(PartialEq, Eq)]
struct Conflict {
    name: &'static str,
    key: Chord,
    reason: String,
}
fn resolve(rows: &[Row], values: &Overrides) -> Resolution {
    let mut order: Vec<_> = (0..rows.len()).collect();
    order.sort_unstable_by_key(|&i| {
        let name = rows[i].route.name;
        (!values.contains_key(name), name)
    });
    let mut result = Resolution {
        keys: vec![vec![]; rows.len()],
        ..Default::default()
    };
    let mut owners: std::collections::HashMap<Chord, Vec<&Row>> = Default::default();
    for i in order {
        let row = &rows[i];
        let b = row.spec();
        if !b.trigger.editable() {
            result.keys[i] = b.defaults.clone();
            continue;
        }
        for &key in row.keys(values) {
            let assigned = owners.entry(key).or_default();
            let reason = if key.mods >= 16 || key.canonical() != key || !b.trigger.accepts(key) {
                format!("{} 不支持 {}", b.title, key.label())
            } else if let Some(other) = assigned.iter().find(|other| {
                let o = other.spec();
                b.scope.overlaps(o.scope) && !b.trigger.parallel(o.trigger)
            }) {
                format!(
                    "{} 冲突：{} 已占用，{} 的此键未启用",
                    key.label(),
                    other.spec().title,
                    b.title
                )
            } else {
                assigned.push(row);
                result.keys[i].push(key);
                continue;
            };
            result.conflicts.push(Conflict {
                name: row.route.name,
                key,
                reason,
            });
        }
    }
    result
}
impl Row {
    fn keys<'a>(&'a self, v: &'a Overrides) -> &'a [Chord] {
        if self.spec().trigger.editable()
            && let Some(keys) = v.get(self.route.name)
        {
            return keys;
        }
        &self.spec().defaults
    }
    fn matches(&self, q: &str) -> bool {
        let b = self.spec();
        let text = format!(
            "{} {} {} {} {} {} {} {}",
            self.route.name,
            b.title,
            self.route.description,
            b.scope.label(),
            b.trigger.label(),
            labels(&self.keys),
            labels(&b.defaults),
            if b.trigger.editable() {
                "可修改"
            } else {
                "只读"
            }
        )
        .to_lowercase();
        q.to_lowercase()
            .split_whitespace()
            .all(|word| text.contains(word))
    }
}
pub(super) fn labels(keys: &[Chord]) -> String {
    if keys.is_empty() {
        return "未绑定".into();
    }
    keys.iter()
        .map(|k| k.label())
        .collect::<Vec<_>>()
        .join(" / ")
}
impl Settings {
    pub fn load() -> Self {
        Self::open(path())
    }
    pub(super) fn open(path: PathBuf) -> Self {
        let mut s = Self {
            path,
            ..Default::default()
        };
        let result = match fs::read(&s.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(anyhow::Error::from),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Overrides::new()),
            Err(e) => Err(e.into()),
        };
        match result {
            Ok(v) => s.overrides = v,
            Err(e) => s.message = format!("配置读取失败，当前使用默认值：{e}；保存将替换原文件"),
        };
        s
    }
    pub fn sync(&mut self, rows: &mut [Row]) {
        let result = resolve(rows, &self.overrides);
        self.apply(rows, result);
    }
    fn apply(&mut self, rows: &mut [Row], result: Resolution) {
        self.stop();
        // 只替换生效键，不动个人配置。插件卸载时受影响的键自动恢复。
        self.conflicts = result.conflicts;
        for (row, keys) in rows.iter_mut().zip(result.keys) {
            row.keys = keys;
        }
    }
    fn prepare(&mut self, rows: &[Row], next: Overrides) -> Result<Save> {
        ensure!(!self.pending, "上一份改键尚未保存");
        let result = resolve(rows, &next);
        // 允许保留已有冲突并改动无关命令，但不能让一次改键抢走别的命令。
        for conflict in &result.conflicts {
            ensure!(
                self.conflicts.contains(conflict),
                "{}。请先清除或更改冲突项。",
                conflict.reason
            );
        }
        self.pending = true;
        Ok(Save {
            path: self.path.clone(),
            next,
        })
    }
    pub(super) fn finish(&mut self, rows: &mut [Row], outcome: Result<Overrides>) -> bool {
        self.pending = false;
        match outcome {
            Ok(next) => {
                self.overrides = next;
                // 写入期间插件可能装卸，不能回填旧行号。
                self.sync(rows);
                self.message = "设置已保存，即时生效".into();
                true
            }
            Err(e) => {
                self.message = format!("未更改：{e:#}");
                false
            }
        }
    }
    pub fn stop(&mut self) {
        self.record = None;
        self.detector = Detector::default();
        self.confirm_reset = false;
    }
    pub fn record_event(&mut self, e: &WindowEvent) -> bool {
        if matches!(e, WindowEvent::Focused(false) | WindowEvent::CloseRequested) {
            self.stop();
            return false;
        }
        let signal = self.detector.event(e);
        let Some(r) = &mut self.record else {
            return false;
        };
        if r.candidate.is_some() {
            return false;
        }
        if let Some(s) = signal
            && ((s.down && s.chord.key.modifier() == 0) || (!s.down && s.chord.key.modifier() != 0))
        {
            r.candidate = Some(s.chord);
        }
        matches!(
            e,
            WindowEvent::MouseInput { .. }
                | WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseWheel { .. }
        )
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui, rows: &[Row]) -> Option<Save> {
        if self.pending {
            ui.label("正在保存快捷键…");
            ui.disable();
        }
        let mut save = None;
        ui.heading("快捷键与鼠标");
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("搜索动作、模式、按键或命令名")
                    .margin(egui::Margin::symmetric(8, 6))
                    .desired_width((ui.available_width() - 96.).max(140.)),
            );
            if ui.button("清空搜索").clicked() {
                self.filter.clear();
            }
            if self.confirm_reset {
                if ui.button("确认全部恢复").clicked() {
                    save = Some(Overrides::new());
                    self.confirm_reset = false;
                }
                if ui.button("保留").clicked() {
                    self.confirm_reset = false;
                }
            } else if ui.button("全部恢复默认").clicked() {
                self.confirm_reset = true;
            }
        });
        ui.weak("互斥模式可复用同一键。鼠标单击与拖动可分别设置。改键后先确认，再写入个人配置。");
        if !self.message.is_empty() {
            ui.colored_label(egui::Color32::LIGHT_YELLOW, &self.message);
        }
        for conflict in &self.conflicts {
            ui.colored_label(egui::Color32::LIGHT_YELLOW, &conflict.reason);
        }
        ui.separator();
        if let Some(rec) = &mut self.record {
            if let Some(row) = rows.iter().find(|r| r.route.name == rec.name) {
                ui.strong(format!("正在设置 · {}", row.spec().title));
                if let Some(c) = rec.candidate {
                    ui.label(format!("已录制：{}", c.label()));
                    if ui.button("确认绑定").clicked() {
                        let mut v = self.overrides.clone();
                        let mut list = if rec.add {
                            row.keys(&v).to_vec()
                        } else {
                            vec![]
                        };
                        list.push(c);
                        if list == row.spec().defaults {
                            v.remove(&rec.name);
                        } else {
                            v.insert(rec.name.clone(), list);
                        }
                        save = Some(v);
                    }
                    if ui.button("重新录制").clicked() {
                        rec.candidate = None;
                    }
                    if ui.button("取消").clicked() {
                        self.stop();
                    }
                } else {
                    ui.label("按键、组合键、鼠标按键或滚轮。单独的修饰键在松开时录入。录入后可取消；切换窗口也会取消。");
                }
            }
        } else {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut group = None;
                    let mut count = 0;
                    for row in rows.iter().filter(|r| r.matches(&self.filter)) {
                        count += 1;
                        let b = row.spec();
                        let name = row.route.name;
                        if group != Some(b.scope) {
                            ui.add_space(6.);
                            ui.heading(b.scope.label());
                            group = Some(b.scope);
                        }
                        ui.push_id(name, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(b.title)
                                    .on_hover_text(format!("{} · {}", name, row.route.description));
                                ui.weak(b.trigger.label());
                                ui.colored_label(
                                    egui::Color32::from_rgb(112, 220, 203),
                                    labels(&row.keys),
                                );
                            });
                            if b.trigger.editable() {
                                ui.horizontal_wrapped(|ui| {
                                    for (text, add) in [("改键", false), ("添加", true)] {
                                        if ui.button(text).clicked() {
                                            self.message.clear();
                                            self.record = Some(Recorder {
                                                name: name.into(),
                                                add,
                                                candidate: None,
                                            });
                                        }
                                    }
                                    if ui.button("清除").clicked() {
                                        let mut v = self.overrides.clone();
                                        v.insert(name.into(), vec![]);
                                        save = Some(v);
                                    }
                                    if ui.button("恢复").clicked() {
                                        let mut v = self.overrides.clone();
                                        v.remove(name);
                                        save = Some(v);
                                    }
                                    ui.weak(format!("默认：{}", labels(&b.defaults)));
                                });
                            } else {
                                ui.weak("只读 · 由界面控件处理");
                            }
                            ui.separator();
                        });
                    }
                    if count == 0 {
                        ui.label("无匹配项，试试「行走」「鼠标」「Shift」。");
                    }
                });
        }
        let next = save?;
        match self.prepare(rows, next) {
            Ok(write) => Some(write),
            Err(e) => {
                self.message = format!("未更改：{e}");
                None
            }
        }
    }
}
