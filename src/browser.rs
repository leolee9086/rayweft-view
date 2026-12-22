//! 目录、预览和应用各自调度；每次从当前页选择下一张预览。
use rayweft_view::catalog::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

fn preview_rect(slot: egui::Rect, size: egui::Vec2) -> egui::Rect {
    let scale = (slot.width() / size.x).min(slot.height() / size.y);
    egui::Rect::from_center_size(slot.center(), size * scale)
}
pub enum Request {
    List {
        id: u64,
        refresh: bool,
    },
    Thumb {
        id: u64,
        entry: Entry,
    },
    Apply {
        id: u64,
        name: String,
        resolution: String,
    },
}
impl Request {
    pub fn id(&self) -> u64 {
        match self {
            Self::List { id, .. } | Self::Thumb { id, .. } | Self::Apply { id, .. } => *id,
        }
    }
}
pub enum Reply {
    List(Vec<Entry>),
    Thumb(egui::ColorImage),
    Applied,
}
#[derive(Default)]
pub struct Browser {
    pub open: bool,
    entries: Vec<Entry>,
    query: String,
    page: usize,
    quality: usize,
    images: HashMap<String, egui::TextureHandle>,
    failed: HashSet<String>,
    requests: VecDeque<Request>,
    list_request: Option<u64>,
    list_failed: bool,
    thumbnail_request: Option<(u64, String)>,
    apply_request: Option<u64>,
    status: String,
}
impl Browser {
    fn next_request_id(&mut self) -> u64 {
        NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
    }
    fn list(&mut self, refresh: bool) {
        if self.list_request.is_some() {
            return;
        }
        let id = self.next_request_id();
        self.list_request = Some(id);
        self.list_failed = false;
        self.requests.push_back(Request::List { id, refresh });
    }
    fn apply(&mut self, name: &str, resolution: &str) {
        if self.apply_request.is_some() {
            return;
        }
        let id = self.next_request_id();
        self.apply_request = Some(id);
        self.status = "正在读取并校验天球…".into();
        self.requests.push_back(Request::Apply {
            id,
            name: name.into(),
            resolution: resolution.into(),
        });
    }
    fn thumbnail(&mut self, entry: &Entry) {
        if self.thumbnail_request.is_some()
            || self.images.contains_key(&entry.id)
            || self.failed.contains(&entry.id)
        {
            return;
        }
        let id = self.next_request_id();
        self.thumbnail_request = Some((id, entry.id.clone()));
        self.requests.push_back(Request::Thumb {
            id,
            entry: entry.clone(),
        });
    }
    pub fn take_requests(&mut self) -> Vec<Request> {
        self.requests.drain(..).collect()
    }
    pub fn release_textures(&mut self) {
        self.images.clear();
        self.failed.clear();
    }
    pub fn reply(&mut self, ctx: Option<&egui::Context>, id: u64, r: anyhow::Result<Reply>) {
        enum Kind {
            List,
            Thumb(String),
            Apply,
        }
        let kind = if self.list_request == Some(id) {
            self.list_request = None;
            Some(Kind::List)
        } else if self
            .thumbnail_request
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            Some(Kind::Thumb(self.thumbnail_request.take().unwrap().1))
        } else if self.apply_request == Some(id) {
            self.apply_request = None;
            Some(Kind::Apply)
        } else {
            None
        };
        let Some(kind) = kind else { return };
        match (kind, r) {
            (Kind::List, Ok(Reply::List(v))) => {
                self.status = format!("{} 个天球", v.len());
                self.entries = v;
                self.page = 0;
                self.failed.clear();
                self.list_failed = false;
            }
            (Kind::Thumb(id), Ok(Reply::Thumb(image))) => {
                let Some(ctx) = ctx else {
                    return;
                };
                if self.images.len() >= 32 {
                    self.images.clear();
                    self.failed.clear();
                }
                self.images.insert(
                    id.clone(),
                    ctx.load_texture(&id, image, egui::TextureOptions::LINEAR),
                );
                self.failed.remove(&id);
            }
            (Kind::Apply, Ok(Reply::Applied)) => self.status = "天球已缓存".into(),
            (Kind::List, Err(e)) => {
                self.list_failed = true;
                self.status = format!("目录请求失败：{e}");
            }
            (Kind::Thumb(id), Err(e)) => {
                self.failed.insert(id);
                self.status = format!("预览请求失败：{e}");
            }
            (Kind::Apply, Err(e)) => self.status = format!("天球请求失败：{e}"),
            _ => {}
        }
    }
    pub fn button(&mut self, ui: &mut egui::Ui) {
        if ui.button("在线天球 · Poly Haven").clicked() {
            self.open = true;
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui) {
        if self.entries.is_empty() && !self.list_failed && self.list_request.is_none() {
            self.list(false);
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("CC0 · Poly Haven");
                if ui
                    .add_enabled(self.list_request.is_none(), egui::Button::new("更新目录"))
                    .clicked()
                {
                    self.list(true);
                }
                if self.list_request.is_some() {
                    ui.label("正在获取目录…");
                }
            });
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.query)
                        .desired_width(f32::INFINITY)
                        .margin(egui::Margin::symmetric(8, 6))
                        .hint_text("搜索英文名称 / 标签，例如 studio"),
                )
                .changed()
            {
                self.page = 0;
            }
            let q = self.query.trim().to_lowercase();
            let matches: Vec<_> = self
                .entries
                .iter()
                .filter(|v| v.search.contains(&q))
                .collect();
            let total = matches.len();
            let items: Vec<Entry> = matches
                .into_iter()
                .skip(self.page * 4)
                .take(4)
                .cloned()
                .collect();
            if self.thumbnail_request.is_none()
                && let Some(item) = items.iter().find(|item| {
                    !self.images.contains_key(&item.id) && !self.failed.contains(&item.id)
                })
            {
                self.thumbnail(item);
            }
            let levels = ["1k", "2k", "4k", "8k"];
            ui.horizontal(|ui| {
                ui.label("分辨率");
                for (i, name) in levels.iter().enumerate() {
                    ui.selectable_value(&mut self.quality, i, *name);
                }
            });
            for item in items {
                ui.separator();
                ui.horizontal(|ui| {
                    if let Some(image) = self.images.get(&item.id) {
                        // 槽位固定，图片在其中等比居中，异步回填时按钮保持原位。
                        let (slot, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(66.), egui::Sense::hover());
                        let rect = preview_rect(slot, image.size_vec2());
                        ui.painter().image(
                            image.id(),
                            rect,
                            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                            egui::Color32::WHITE,
                        );
                    } else {
                        if self.failed.contains(&item.id) {
                            if ui.small_button("重试预览").clicked() {
                                self.failed.remove(&item.id);
                                self.thumbnail(&item);
                            }
                        } else {
                            ui.allocate_space(egui::vec2(66., 66.));
                        }
                    }
                    ui.vertical(|ui| {
                        ui.label(&item.name);
                        if ui
                            .add_enabled(
                                self.apply_request.is_none(),
                                egui::Button::new("下载并应用"),
                            )
                            .clicked()
                        {
                            self.apply(&item.id, levels[self.quality]);
                        }
                    });
                });
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.page > 0, egui::Button::new("上一页"))
                    .clicked()
                {
                    self.page -= 1;
                }
                ui.label(format!("{} / {}", self.page + 1, total.div_ceil(4).max(1)));
                if ui
                    .add_enabled((self.page + 1) * 4 < total, egui::Button::new("下一页"))
                    .clicked()
                {
                    self.page += 1;
                }
                if self.thumbnail_request.is_some() {
                    ui.label("正在获取预览…");
                }
                if self.apply_request.is_some() {
                    ui.label("正在下载并读取天球…");
                }
            });
            ui.weak(&self.status);
        });
    }
}

#[cfg(test)]
#[path = "../tests/unit/browser.rs"]
mod tests;
