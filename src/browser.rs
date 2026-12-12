//! 目录与图片按需获取。每次只请求一个资源，切页不会排队抓取整站。
use rayweft_view::catalog::Entry;
use std::collections::{HashMap, HashSet};
pub enum Request {
    List(bool),
    Thumb(Entry),
    Apply(String, String),
}
pub enum Reply {
    List(Vec<Entry>),
    Thumb(String, egui::ColorImage),
    Applied,
}
#[derive(Default)]
pub struct Browser {
    open: bool,
    entries: Vec<Entry>,
    query: String,
    page: usize,
    quality: usize,
    images: HashMap<String, egui::TextureHandle>,
    failed: HashSet<String>,
    busy: bool,
    status: String,
    pub request: Option<Request>,
}
impl Browser {
    fn send(&mut self, r: Request) {
        self.busy = true;
        self.request = Some(r);
    }
    pub fn reply(&mut self, ctx: &egui::Context, r: anyhow::Result<Reply>) {
        self.busy = false;
        match r {
            Ok(Reply::List(v)) => {
                self.status = format!("{} 个天球", v.len());
                self.entries = v;
                self.page = 0;
                self.failed.clear();
            }
            Ok(Reply::Thumb(id, image)) => {
                if self.images.len() >= 32 {
                    self.images.clear();
                    self.failed.clear();
                }
                self.images.insert(
                    id.clone(),
                    ctx.load_texture(id, image, egui::TextureOptions::LINEAR),
                );
            }
            Ok(Reply::Applied) => self.status = "天球已缓存".into(),
            Err(e) => self.status = format!("请求失败：{e}"),
        }
    }
    pub fn button(&mut self, ui: &mut egui::Ui) {
        if ui.button("在线天球 · Poly Haven").clicked() {
            self.open = true;
            if self.entries.is_empty() && !self.busy {
                self.send(Request::List(false));
            }
        }
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Poly Haven · 免费 HDR 天球")
            .open(&mut open)
            .default_pos([16., 46.])
            .default_width(338.)
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("CC0 · Poly Haven");
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("更新目录"))
                        .clicked()
                    {
                        self.send(Request::List(true));
                    }
                });
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.query)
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
                            ui.image((image.id(), egui::vec2(66., 66.)));
                        } else {
                            ui.allocate_space(egui::vec2(66., 66.));
                            if !self.busy && self.failed.insert(item.id.clone()) {
                                self.send(Request::Thumb(item.clone()));
                            }
                        }
                        ui.vertical(|ui| {
                            ui.label(&item.name);
                            if ui
                                .add_enabled(!self.busy, egui::Button::new("下载并应用"))
                                .clicked()
                            {
                                self.status = "正在读取并校验天球…".into();
                                self.send(Request::Apply(
                                    item.id.clone(),
                                    levels[self.quality].into(),
                                ));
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
                    if self.busy {
                        ui.spinner();
                    }
                });
                ui.weak(&self.status);
            });
        self.open = open;
    }
}
