//! 系统拖入 PAT 或截面图片：悬停只查几何，收到释放后才打开文件。每次手势至多一份
//! 后台求交和一份最新点；放下的坐标优先，迟到的预览不能代替最后一次命中。
mod mask;
#[cfg(test)]
#[path = "../tests/unit/section_drop.rs"]
mod tests;
use crate::model_io;
use anyhow::{Context, Result, ensure};
use egui::{Color32, Pos2, Rect};
use rayweft_view::{
    camera::Orbit,
    clipping::section::{DropScene, Pattern, Target},
    scene::Document,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
mod scale;
mod window;
use scale::{ScaleAction, ScaleDialog};

#[derive(Clone, Copy, PartialEq)]
struct View {
    camera: Orbit,
    size: [u32; 2],
}

#[derive(Clone, Copy, PartialEq)]
struct Sample {
    view: View,
    pixel: [f32; 2],
}

struct Library {
    source: String,
    names: Arc<[String]>,
}

impl Library {
    fn load(path: &Path) -> Result<Self> {
        let source = model_io::read_pat(path)?;
        let names = Pattern::names(&source)?
            .into_iter()
            .map(str::to_owned)
            .collect();
        Ok(Self { source, names })
    }
    fn compile(&self, i: usize) -> Result<Arc<Pattern>> {
        let name = self.names.get(i).context("请选择图案")?;
        Ok(Pattern::parse(&self.source, Some(name), None)?.into())
    }
}

struct Preview {
    target: Target,
    mask: Arc<egui::ColorImage>,
    view: View,
}

impl Preview {
    fn at(scene: &mut DropScene, sample: Sample, old: Option<Self>) -> Result<Self> {
        let Sample { view, pixel } = sample;
        let target = scene.pick(view.camera, view.size, pixel)?;
        let mask = if let Some(last) = old
            && last.view == view
            && last.target.same_region(&target)
        {
            last.mask
        } else {
            let pixels = mask::raster(view, target.frame(), target.region())?;
            Arc::new(egui::ColorImage::from_rgba_premultiplied(
                [pixels.width() as usize, pixels.height() as usize],
                pixels.data(),
            ))
        };
        Ok(Self { target, mask, view })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Pat,
    Image(f64),
}

impl Source {
    fn route(path: &Path, width: Option<f64>) -> Option<Self> {
        let ext = path.extension()?;
        if ext.eq_ignore_ascii_case("pat") {
            return Some(Self::Pat);
        }
        // 显式开启后只接管这三种静态图片；HDR/EXR 始终交给天球。
        let width = width?;
        ["png", "jpg", "jpeg", "webp"]
            .iter()
            .any(|s| ext.eq_ignore_ascii_case(s))
            .then_some(Self::Image(width))
    }

    fn load(self, path: &Path) -> Result<Loaded> {
        Ok(match self {
            Self::Pat => {
                let lib = Library::load(path)?;
                // 单项与图片一起在本次读取中完成；多项只列名称，坏条目不能拖累其它选择。
                if lib.names.len() == 1 {
                    Loaded::Ready(lib.compile(0)?)
                } else {
                    Loaded::Choose(lib)
                }
            }
            Self::Image(width) => Loaded::Ready(Pattern::read_image(path, width)?.into()),
        })
    }
}

enum Loaded {
    Choose(Library),
    Ready(Arc<Pattern>),
}

enum Stage {
    Hover,
    Released(Sample),
    Choose(Library),
    Compiling,
    Scale,
}

struct Drag {
    document: u64,
    // 已存图案只用文档中的条目，不构造虚拟文件，也不重新打开外部库。
    file: Option<(PathBuf, Source)>,
    stage: Stage,
    // 后台独占缓存期间为空；同手势不会并行排队多次切分。
    scene: Option<DropScene>,
    preview: Option<Preview>,
    last: Option<Sample>,
    wake: Instant,
}

struct Reply {
    scene: DropScene,
    sample: Sample,
    released: bool,
    outcome: Result<(Preview, Option<Loaded>)>,
}

impl Drag {
    fn new(document: u64, path: PathBuf, source: Source, doc: &mut Document) -> Result<Self> {
        Self::from_input(document, Some((path, source)), doc)
    }

    fn from_input(
        document: u64,
        file: Option<(PathBuf, Source)>,
        doc: &mut Document,
    ) -> Result<Self> {
        Ok(Self {
            document,
            file,
            stage: Stage::Hover,
            scene: Some(doc.drop_scene()?),
            preview: None,
            last: None,
            wake: Instant::now(),
        })
    }

    fn start(&mut self, sample: Sample) -> Option<impl FnOnce() -> Reply + Send + 'static + use<>> {
        let released = matches!(self.stage, Stage::Released(_));
        if !matches!(self.stage, Stage::Hover | Stage::Released(_))
            || (!released && self.last == Some(sample))
        {
            return None;
        }
        let mut scene = self.scene.take()?;
        self.last = Some(sample);
        let old = self.preview.take();
        let file = if released { self.file.clone() } else { None };
        Some(move || {
            let outcome = Preview::at(&mut scene, sample, old).and_then(|preview| {
                let library = file.map(|(p, source)| source.load(&p)).transpose()?;
                Ok((preview, library))
            });
            Reply {
                scene,
                sample,
                released,
                outcome,
            }
        })
    }
}

/// 模式只属于当前视口。宽度可再次沿用，但投放意图不跨文件手势。
struct PictureMode {
    armed: bool,
    width_m: f64,
}

impl Default for PictureMode {
    fn default() -> Self {
        Self {
            armed: false,
            width_m: Pattern::DEFAULT_WIDTH_M,
        }
    }
}

impl PictureMode {
    fn width(&self) -> Option<f64> {
        self.armed.then_some(self.width_m)
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        if ui
            .selectable_label(self.armed, "截面图片")
            .on_hover_text(
                "仅下一次把 PNG、JPEG 或 WebP 拖到截面时填图。再点取消；普通拖图仍贴材质。",
            )
            .clicked()
        {
            self.armed = !self.armed;
        }
        if self.armed {
            ui.label("平铺宽度");
            ui.add(
                egui::DragValue::new(&mut self.width_m)
                    .speed(0.01)
                    .range(0.000001..=1_000_000.)
                    .max_decimals(6)
                    .suffix(" 米"),
            );
            ui.colored_label(Color32::LIGHT_YELLOW, "拖一张图片到封闭截面 · 仅本次");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Brush {
    Region,
    Face,
}

impl Brush {
    fn apply(
        self,
        target: Target,
        scene: DropScene,
        doc: &mut Document,
        slot: usize,
    ) -> Result<bool> {
        match self {
            Self::Region => target.apply(scene, doc, Some(Arc::new(Pattern::material(slot)))),
            Self::Face => target.apply_face(scene, doc, slot),
        }
    }
}

#[derive(Default)]
pub(crate) struct Overlay {
    brush: Option<Brush>,
    pending: Option<u64>,
    // 只锁定互斥的截面工具，后台读取不把整个视口变成模态窗口。
    drop_ticket: Option<u64>,
    picture: PictureMode,
    texture: Option<(Arc<egui::ColorImage>, egui::TextureHandle, View)>,
    hint: String,
    names: Arc<[String]>,
    selected: Option<Option<usize>>,
    adjust: bool,
    scale: Option<ScaleDialog>,
}

impl Overlay {
    /// 行号只在按下时从材质面板取；后台携带文档槽，绝不携带易过期的行号。
    pub(crate) fn toolbar(&mut self, ui: &mut egui::Ui, row: Option<usize>) {
        if self.drop_ticket.is_some() {
            return;
        }
        if self.pending.is_some() {
            if ui.button("取消截面赋材").clicked() {
                self.cancel_brush();
            }
            return;
        }
        self.picture.toolbar(ui);
        if self.picture.armed || row.is_none() {
            self.brush = None;
        }
        if self.picture.armed {
            self.adjust = false;
        }
        if ui
            .selectable_label(self.adjust, "PAT 比例")
            .on_hover_text("点已填充的截面，调整现有图案的大小")
            .clicked()
        {
            self.adjust = !self.adjust;
            self.picture.armed = false;
            self.brush = None;
        }
        if self.adjust {
            ui.colored_label(
                Color32::LIGHT_YELLOW,
                "单击已有 PAT 的截面 · 右键或 Esc 取消",
            );
        }
        let Some(row) = row else { return };
        if ui
            .selectable_label(self.brush.is_some(), "截面材质")
            .on_hover_text("先在材质调节中选择或吸取材质并退出吸管，再将它用在截面上。")
            .clicked()
        {
            self.picture.armed = false;
            self.adjust = false;
            self.brush = self.brush.is_none().then_some(Brush::Region);
        }
        if let Some(brush) = &mut self.brush {
            ui.selectable_value(brush, Brush::Region, "单区");
            ui.selectable_value(brush, Brush::Face, "整面")
                .on_hover_text("替换该框面当前所有封闭实区的填充，一次撤销");
            ui.colored_label(
                Color32::LIGHT_YELLOW,
                format!("材质行 {row} · 单击截面 · 右键或 Esc 取消"),
            );
        }
    }

    pub(crate) fn painting(&self) -> bool {
        self.adjust || self.brush.is_some() || self.pending.is_some()
    }

    pub(crate) fn cancel_brush(&mut self) {
        self.adjust = false;
        self.brush = None;
        self.pending = None;
    }

    pub fn modal(&self) -> bool {
        self.scale.is_some() || !self.names.is_empty()
    }

    fn show(&mut self, ctx: &egui::Context, preview: &Preview) -> bool {
        if self
            .texture
            .as_ref()
            .is_none_or(|(old, _, _)| !Arc::ptr_eq(old, &preview.mask))
        {
            let tex = ctx.load_texture(
                "剖面选区",
                preview.mask.clone(),
                egui::TextureOptions::LINEAR,
            );
            self.texture = Some((preview.mask.clone(), tex, preview.view));
            self.hint = "松开放置剖面图案".into();
            return true;
        }
        false
    }

    pub fn paint(&mut self, ctx: &egui::Context, args: Option<(Orbit, [u32; 2])>) {
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::background());
        if let Some((_, tex, view)) = &self.texture
            && args == Some((view.camera, view.size))
        {
            painter.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
                Color32::WHITE,
            );
        }
        if let Some(dialog) = &mut self.scale {
            dialog.show(ctx);
        } else if self.modal() {
            let response = egui::Modal::new("section-pat-library".into()).show(ctx, |ui| {
                ui.set_width(320.);
                ui.heading("选择剖面图案");
                let line = ui.text_style_height(&egui::TextStyle::Button) + 8.;
                egui::ScrollArea::vertical().max_height(320.).show_rows(
                    ui,
                    line,
                    self.names.len(),
                    |ui, rows| {
                        for i in rows {
                            if ui
                                .add_sized(
                                    [ui.available_width(), line],
                                    egui::Button::new(&self.names[i]).truncate(),
                                )
                                .clicked()
                            {
                                self.selected = Some(Some(i));
                            }
                        }
                    },
                );
                if ui.button("取消").clicked() {
                    self.selected = Some(None);
                }
            });
            if response.should_close() {
                self.selected = Some(None);
            }
        } else if self.pending.is_some() || !self.hint.is_empty() {
            egui::Area::new("section-hint".into())
                .anchor(egui::Align2::CENTER_BOTTOM, [0., -42.])
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(if self.pending.is_some() {
                            "正在定位截面… · Esc 取消"
                        } else {
                            &self.hint
                        });
                    });
                });
        }
    }
}

/// 一次系统手势的文件通常逐条抵达。已知是多选时拒绝其中所有截面填充，
/// 仍把同批普通模型交还原有队列。没有悬停通知的平台也支持直接放下。
#[derive(Default)]
struct Batch {
    count: usize,
    multiple: bool,
    ours: bool,
    // 忙时拒收覆盖同一手势中的所有文件，不能在旧任务结束后重新放行。
    refused: bool,
    width: Option<f64>,
}

impl Batch {
    /// 同一次系统拖入在首个悬停冻结意图，即使切换了文档或收起工具条，
    /// 后到的松手也不能误作普通贴图。无悬停的平台以松手时状态为准。
    fn route(&self, path: &Path, width: Option<f64>) -> Option<Source> {
        Source::route(path, if self.count == 0 { width } else { self.width })
    }

    fn hover(&mut self, path: &Path, width: Option<f64>) -> Option<Source> {
        if self.count == 0 {
            self.width = width;
        }
        let source = self.route(path, width);
        self.count += 1;
        self.ours |= source.is_some();
        self.multiple = self.count > 1;
        source
    }
    fn drop_one(&mut self) -> bool {
        let single = !self.multiple;
        self.count = self.count.saturating_sub(1);
        if self.count == 0 {
            *self = Self::default();
        }
        single
    }
}

#[derive(Default)]
pub(crate) struct State {
    generation: u64,
    drag: Option<Drag>,
    batch: Batch,
    notice_until: Option<Instant>,
}

/// 普通文件可以继续分流；已取消或已拒绝的手势必须在这里消费到底。
#[derive(Debug, PartialEq)]
enum FileAction<'a> {
    Pass,
    Consume,
    Busy,
    Multiple { consume: bool },
    Begin(&'a Path, Source),
    Release(&'a Path, Source),
    Cancel,
    Changed,
}

impl State {
    pub(crate) fn reset_document(&mut self) {
        // 文档和面板结束，系统手势却可能还在。保留批次到最后一次松手或系统取消，
        // 防止旧图片变成贴图、旧 PAT 在新文档重新开始。
        self.generation += 1;
        self.drag = None;
        self.notice_until = None;
    }

    fn hover<'a>(&mut self, path: &'a Path, width: Option<f64>) -> FileAction<'a> {
        let source = self.batch.hover(path, width);
        self.batch.refused |= self.drag.as_ref().is_some_and(Drag::waiting);
        if self.batch.refused {
            return FileAction::Consume;
        }
        if self.batch.multiple && self.batch.ours {
            return FileAction::Multiple {
                consume: source.is_some(),
            };
        }
        source.map_or(FileAction::Pass, |s| FileAction::Begin(path, s))
    }

    fn cancel_hover(&mut self) -> FileAction<'static> {
        let batch = std::mem::take(&mut self.batch);
        if batch.refused {
            return FileAction::Consume;
        }
        if !batch.ours {
            return FileAction::Pass;
        }
        // 系统取消的是新悬停，不能关闭先前已松手的列表或清空其它操作的提示。
        if self.drag.as_ref().is_some_and(|d| !d.waiting()) {
            FileAction::Cancel
        } else {
            FileAction::Consume
        }
    }

    fn dropped<'a>(&mut self, path: &'a Path, width: Option<f64>) -> FileAction<'a> {
        let source = self.batch.route(path, width);
        let ours = self.batch.ours;
        let refused = self.batch.refused;
        let single = self.batch.drop_one();
        if self.drag.as_ref().is_some_and(Drag::waiting) {
            return FileAction::Busy;
        }
        if refused {
            return FileAction::Consume;
        }
        if single && ours {
            let Some(drag) = &self.drag else {
                return FileAction::Consume;
            };
            if !drag
                .file
                .as_ref()
                .is_some_and(|(p, s)| p == path && source == Some(*s))
            {
                return FileAction::Changed;
            }
        }
        match source {
            Some(s) if single => FileAction::Release(path, s),
            Some(_) => FileAction::Consume,
            None => FileAction::Pass,
        }
    }

    fn begin(&mut self, drag: Drag, overlay: &mut Overlay) {
        self.generation += 1;
        self.drag = Some(drag);
        self.notice_until = None;
        overlay.cancel_brush();
        overlay.drop_ticket = Some(self.generation);
    }

    /// 拒收、取消和成功共用同一处归还工具、清理选择与高亮。
    fn finish(&mut self, overlay: Option<&mut Overlay>, message: String) -> bool {
        self.drag = None;
        self.notice_until = (!message.is_empty()).then(|| Instant::now() + Duration::from_secs(5));
        overlay.is_some_and(|p| {
            let unlock = p.drop_ticket.take().is_some();
            p.hint(message) || unlock
        })
    }

    fn brush_ticket(&mut self) -> Result<u64> {
        ensure!(self.drag.is_none(), "请先完成截面文件投放");
        self.generation += 1;
        Ok(self.generation)
    }

    fn owns_panel(&self, overlay: Option<&Overlay>) -> bool {
        overlay.is_some_and(|p| p.drop_ticket == Some(self.generation))
    }

    fn accepts(&self, generation: u64) -> bool {
        self.generation == generation && self.drag.is_some()
    }
}

enum Update {
    Retry(Sample),
    Hint(String),
    Show,
    Choose,
    Apply(Arc<Pattern>),
    Adjust,
}

impl Drag {
    fn waiting(&self) -> bool {
        !matches!(self.stage, Stage::Hover)
    }

    fn processing(&self) -> bool {
        matches!(self.stage, Stage::Released(_) | Stage::Compiling)
    }

    fn release(&mut self, sample: Sample) {
        self.last = Some(sample);
        self.stage = Stage::Released(sample);
    }

    /// 收回切面缓存之后再调度。即使悬停结果刚好命中同一点，也不能省掉
    /// 释放阶段的文件读取；反过来，悬停时碰到孔不妨碍随后在实区松手。
    fn receive(&mut self, reply: Reply, current: Result<Sample>) -> Result<Update> {
        let Reply {
            scene,
            sample,
            released,
            outcome,
        } = reply;
        self.scene = Some(scene);
        if let Stage::Released(end) = self.stage {
            if !released {
                self.preview = outcome.ok().map(|(p, _)| p);
                return Ok(Update::Retry(end));
            }
            ensure!(
                sample == end && current? == end,
                "落点所在视口已改变，请重新拖入图案"
            );
            let (preview, library) = outcome?;
            self.preview = Some(preview);
            if self.file.is_none() {
                return Ok(Update::Adjust);
            }
            return Ok(match library.context("未读取截面填充")? {
                Loaded::Ready(pattern) => Update::Apply(pattern),
                Loaded::Choose(lib) => {
                    self.stage = Stage::Choose(lib);
                    Update::Choose
                }
            });
        }
        let current = match current {
            Ok(s) => s,
            Err(e) => {
                self.last = None;
                return Ok(Update::Hint(e.to_string()));
            }
        };
        if sample != current {
            // 本次结果没有上屏。下一次唤醒前即使光标又折回原点，也要重新显示。
            self.last = None;
            self.preview = outcome.ok().map(|(p, _)| p);
            return Ok(Update::Retry(current));
        }
        match outcome {
            Ok((preview, _)) => {
                self.preview = Some(preview);
                Ok(Update::Show)
            }
            Err(e) => Ok(Update::Hint(format!("{e:#}"))),
        }
    }

    /// 一次选择只能提交一次。把已经读到的整库移给后台；这里不再访问文件，
    /// 文件被替换、移动或删除都不会改变列表中那一项的内容。
    fn choose(
        &mut self,
        index: usize,
    ) -> Result<impl FnOnce() -> Result<Arc<Pattern>> + Send + use<>> {
        let Stage::Choose(lib) = std::mem::replace(&mut self.stage, Stage::Compiling) else {
            anyhow::bail!("没有待选择的图案库");
        };
        Ok(move || lib.compile(index))
    }

    fn apply(self, doc: &mut Document, view: View, pattern: Arc<Pattern>) -> Result<String> {
        let preview = self.preview.context("没有选中截面")?;
        ensure!(preview.view == view, "机位或画幅已改变，请重新拖入图案");
        let name = match pattern.image_size() {
            Some([w, h]) => format!("截面图片 {w}×{h} · 宽 {} 米", pattern.unit_m()),
            None => pattern.name().to_owned(),
        };
        let changed =
            preview
                .target
                .apply(self.scene.context("仍在定位截面")?, doc, Some(pattern))?;
        Ok(if changed {
            format!("已放置「{name}」· 剖面填充随场景保存")
        } else {
            format!("此区域已使用「{name}」")
        })
    }
}

/// egui 的窗口位置按逻辑点计量；系统拖入与射线拾取都使用客户区物理像素。
fn over_panel(ctx: &egui::Context, [x, y]: [f32; 2]) -> bool {
    let p = egui::pos2(x, y) / ctx.pixels_per_point();
    ctx.layer_id_at(p)
        .is_some_and(|l| l.order != egui::Order::Background)
}

impl Overlay {
    /// 确认后收起列表，但保留已核准的截面高亮直到完成或取消。
    fn processing(&mut self, message: &str) {
        self.scale = None;
        self.names = Arc::default();
        self.selected = None;
        self.hint = format!("{message}… · Esc 取消");
    }

    fn hint(&mut self, message: String) -> bool {
        let changed = self.texture.take().is_some() || self.modal() || self.hint != message;
        self.scale = None;
        self.names = Arc::default();
        self.selected = None;
        self.hint = message;
        changed
    }
}
