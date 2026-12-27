//! 天球会话归宿主所有。关闭工具窗只释放预览纹理，不中断目录或用户明确选择的照明。
mod command;
pub(crate) mod environment;
mod window;
use anyhow::{Result, ensure};
pub(crate) use command::{Action, register};
use rayweft_view::{
    catalog::{Catalog, Entry},
    environment::Panorama,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
pub(crate) use window::dropped;
static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);
const PAGE_SIZE: usize = 4;
const LEVELS: [&str; 4] = ["1k", "2k", "4k", "8k"];

fn next_id() -> u64 {
    NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) enum Request {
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
    Local {
        id: u64,
        path: PathBuf,
    },
}
impl Request {
    fn id(&self) -> u64 {
        match self {
            Self::List { id, .. }
            | Self::Thumb { id, .. }
            | Self::Apply { id, .. }
            | Self::Local { id, .. } => *id,
        }
    }
    fn fetch(self, provider: &Catalog) -> Result<Reply> {
        match self {
            Self::List { refresh, .. } => provider.list(refresh).map(Reply::List),
            Self::Thumb { entry, .. } => provider.thumbnail(&entry).map(Reply::Thumb),
            Self::Apply {
                name, resolution, ..
            } => provider.load(&name, &resolution).map(Reply::Map),
            Self::Local { path, .. } => Panorama::load(&path).map(Reply::Map),
        }
    }
    // 工作线程只返回数据。下载、解码和写缓存都没有修改场景或宣告成功的权限。
    pub(crate) fn dispatch(
        self,
        files: &crate::files::Files,
        provider: Arc<Catalog>,
        done: impl FnOnce(u64, Result<Reply>) + Send + 'static,
    ) -> std::result::Result<(), (u64, anyhow::Error)> {
        let id = self.id();
        // 本地图与其它文件读取共享容量，慢网仍由独立下载线程负责。
        if matches!(self, Self::Local { .. }) {
            return files
                .dispatch(
                    crate::files::Lane::Read,
                    move || self.fetch(&provider),
                    move |reply| done(id, reply),
                )
                .map_err(|e| (id, e));
        }
        std::thread::Builder::new()
            .name("sky-loader".into())
            .spawn(move || {
                let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.fetch(&provider)
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("天球读取线程异常")));
                done(id, reply);
            })
            .map(drop)
            .map_err(|e| (id, e.into()))
    }
}
pub(crate) enum Reply {
    List(Vec<Entry>),
    Thumb(egui::ColorImage),
    Map(Panorama),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Pending,
    Superseded,
    Failed,
    Configured,
    Applied,
}
#[derive(Serialize)]
struct Receipt {
    request: u64,
    name: String,
    state: Phase,
    error: Option<String>,
}
impl Receipt {
    fn label(&self) -> String {
        let verb = match self.state {
            Phase::Pending => "正在读取天球",
            Phase::Superseded => "已保留较新的灯光设置",
            Phase::Failed => "天球应用失败",
            Phase::Configured => "已设置天球，等待光追就绪",
            Phase::Applied => "已应用天球",
        };
        format!(
            "{verb}：{}{}",
            self.name,
            self.error
                .as_ref()
                .map_or(String::new(), |e| format!(" · {e}"))
        )
    }
}
#[derive(Default)]
pub(crate) struct Browser {
    entries: Vec<Entry>,
    query: String,
    page: usize,
    quality: usize,
    images: HashMap<String, egui::TextureHandle>,
    failed: HashSet<String>,
    requests: VecDeque<Request>,
    list_request: Option<u64>,
    list_error: Option<String>,
    thumbnail_request: Option<(u64, String)>,
    discard_preview: bool,
    apply_request: Option<u64>,
    // 旧工作可以收尾，但不能因连续切换而同时下载多张大图。
    downloading: Option<u64>,
    decoding: Option<u64>,
    next_local: Option<Request>,
    history: VecDeque<Receipt>,
    current: Option<u64>,
}
impl Browser {
    fn list(&mut self, refresh: bool) {
        if self.list_request.is_some() {
            return;
        }
        let id = next_id();
        self.list_request = Some(id);
        self.list_error = None;
        self.requests.push_back(Request::List { id, refresh });
    }
    fn begin(&mut self, name: String) -> u64 {
        self.supersede();
        let request = next_id();
        self.apply_request = Some(request);
        // 只留轻量回执；当前生效的记录即使连续失败也可查询。
        if self.history.len() >= 16 {
            let i = usize::from(
                self.history
                    .front()
                    .is_some_and(|r| Some(r.request) == self.current),
            );
            self.history.remove(i);
        }
        self.history.push_back(Receipt {
            request,
            name,
            state: Phase::Pending,
            error: None,
        });
        request
    }
    fn can_apply(&self) -> bool {
        self.apply_request.is_none() && self.downloading.is_none()
    }
    fn apply(&mut self, name: &str, resolution: &str) -> Result<u64> {
        ensure!(self.can_apply(), "已有天球在读取，请等待其结束");
        let id = self.begin(format!("{name}-{resolution}.hdr"));
        self.downloading = Some(id);
        self.requests.push_back(Request::Apply {
            id,
            name: name.into(),
            resolution: resolution.into(),
        });
        Ok(id)
    }
    fn local(&mut self, path: PathBuf) {
        let id = self.begin(
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        );
        let work = Request::Local { id, path };
        if self.decoding.is_some() {
            self.next_local = Some(work);
        } else {
            self.decoding = Some(id);
            self.requests.push_back(work);
        }
    }
    pub(crate) fn selection(&self) -> (Option<u64>, Option<u64>) {
        (self.current, self.apply_request)
    }
    pub(crate) fn supersede(&mut self) {
        self.next_local = None;
        if let Some(id) = self.apply_request.take()
            && let Some(receipt) = self.history.back_mut()
        {
            debug_assert_eq!(receipt.request, id);
            receipt.state = Phase::Superseded;
        }
    }
    /// 仅在实际消费者提交后填写结果。失败不得替换仍有效的上一个天球。
    pub(crate) fn finish(&mut self, id: u64, result: Result<Phase>) {
        if self.apply_request != Some(id) {
            return;
        }
        self.apply_request = None;
        let receipt = self.history.back_mut().expect("应用请求有回执");
        match result {
            Ok(phase) => {
                self.current = Some(id);
                receipt.state = phase;
            }
            Err(e) => {
                receipt.state = Phase::Failed;
                receipt.error = Some(format!("{e:#}"));
            }
        }
    }
    fn thumbnail(&mut self, entry: &Entry) {
        if self.thumbnail_request.is_some()
            || self.images.contains_key(&entry.id)
            || self.failed.contains(&entry.id)
        {
            return;
        }
        let id = next_id();
        self.thumbnail_request = Some((id, entry.id.clone()));
        self.discard_preview = false;
        self.requests.push_back(Request::Thumb {
            id,
            entry: entry.clone(),
        });
    }
    pub(crate) fn take_requests(&mut self) -> Vec<Request> {
        self.requests.drain(..).collect()
    }
    pub(crate) fn release_textures(&mut self) {
        self.images.clear();
        self.failed.clear();
        self.discard_preview = true;
    }
    /// 旧回复仍需归还对应的在途名额。只有最新有效的天球可以继续交给照明宿主。
    pub(crate) fn reply(
        &mut self,
        ctx: Option<&egui::Context>,
        id: u64,
        r: Result<Reply>,
    ) -> Option<Result<Panorama>> {
        if self.list_request == Some(id) {
            self.list_request = None;
            match r {
                Ok(Reply::List(entries)) => {
                    self.release_textures();
                    self.entries = entries;
                    self.page = self
                        .page
                        .min(self.matches().0.saturating_sub(1) / PAGE_SIZE);
                    self.list_error = None;
                }
                Err(e) => self.list_error = Some(format!("{e:#}")),
                _ => self.list_error = Some("目录回复类型错误".into()),
            }
        } else if self
            .thumbnail_request
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            let key = self.thumbnail_request.take()?.1;
            if self.discard_preview {
                return None;
            }
            if let Ok(Reply::Thumb(image)) = r {
                let ctx = ctx?;
                if self.images.len() >= 32 {
                    self.images.clear();
                }
                self.images.insert(
                    key.clone(),
                    ctx.load_texture(&key, image, egui::TextureOptions::LINEAR),
                );
                self.failed.remove(&key);
            } else {
                self.failed.insert(key);
            }
        } else {
            if self.downloading == Some(id) {
                self.downloading = None;
            } else if self.decoding == Some(id) {
                self.decoding = None;
                if let Some(next) = self.next_local.take() {
                    self.decoding = Some(next.id());
                    self.requests.push_back(next);
                }
            } else {
                return None;
            }
            if self.apply_request == Some(id) {
                return Some(r.and_then(|reply| match reply {
                    Reply::Map(map) => Ok(map),
                    _ => anyhow::bail!("天球回复类型错误"),
                }));
            }
        }
        None
    }
    pub fn show(&mut self, ui: &mut egui::Ui) {
        if self.entries.is_empty() && self.list_error.is_none() && self.list_request.is_none() {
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
                self.change_page(0);
            }
            let (total, items) = self.matches();
            if self.thumbnail_request.is_none()
                && let Some(item) = items.iter().find(|item| {
                    !self.images.contains_key(&item.id) && !self.failed.contains(&item.id)
                })
            {
                self.thumbnail(item);
            }
            ui.horizontal(|ui| {
                ui.label("分辨率");
                for (i, name) in LEVELS.iter().enumerate() {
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
                            .add_enabled(self.can_apply(), egui::Button::new("下载并应用"))
                            .clicked()
                        {
                            self.apply(&item.id, LEVELS[self.quality])
                                .expect("按钮仅在空闲时可用");
                        }
                    });
                });
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.page > 0, egui::Button::new("上一页"))
                    .clicked()
                {
                    self.change_page(self.page - 1);
                }
                ui.label(format!(
                    "{} / {}",
                    self.page + 1,
                    total.div_ceil(PAGE_SIZE).max(1)
                ));
                if ui
                    .add_enabled(
                        (self.page + 1) * PAGE_SIZE < total,
                        egui::Button::new("下一页"),
                    )
                    .clicked()
                {
                    self.change_page(self.page + 1);
                }
                if self.thumbnail_request.is_some() {
                    ui.label("正在获取预览…");
                }
            });
            if let Some(err) = &self.list_error {
                ui.label(format!("目录请求失败：{err}，可更新目录重试"));
            }
            if let Some(receipt) = self.history.back() {
                ui.label(receipt.label());
            }
            if self.downloading.is_some() && self.apply_request != self.downloading {
                ui.weak("正在结束上一次下载…");
            }
        });
    }
    fn filtered(&self, query: &str) -> impl Iterator<Item = &Entry> {
        let q = query.trim().to_lowercase();
        self.entries.iter().filter(move |v| v.search.contains(&q))
    }
    fn matches(&self) -> (usize, Vec<Entry>) {
        let mut items = Vec::with_capacity(PAGE_SIZE);
        let mut total = 0;
        for entry in self.filtered(&self.query) {
            if total / PAGE_SIZE == self.page {
                items.push(entry.clone());
            }
            total += 1;
        }
        (total, items)
    }
    fn change_page(&mut self, page: usize) {
        self.page = page;
        self.discard_preview = true;
    }
}

fn preview_rect(slot: egui::Rect, size: egui::Vec2) -> egui::Rect {
    let scale = (slot.width() / size.x).min(slot.height() / size.y);
    egui::Rect::from_center_size(slot.center(), size * scale)
}

#[cfg(test)]
#[path = "../tests/unit/browser.rs"]
mod tests;
