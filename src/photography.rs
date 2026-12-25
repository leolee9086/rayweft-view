//! 摄像出图：只调度额外的采样工作并分发已发布的成片。
mod physical;
#[cfg(any(windows, test))]
mod views;
pub(crate) use physical::{ActiveShot, Built, SceneBuilder};
#[cfg(any(windows, test))]
pub(crate) use views::{PhotoViews, Preparation};
mod writer;
use crate::render_session::{FrozenView, RenderResult, RenderSession, Request, Stamp};
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use rayweft_output::Target;
use rayweft_view::{
    camera::{Orbit, Views},
    transforms::CameraEdit,
};
use std::{convert::Infallible, path::PathBuf, sync::Arc};
pub(crate) use writer::{Receipt, Writer};

pub struct Photography;
pub struct PhotographyPlugin;
impl Service for Photography {
    const NAME: &'static str = "rayweft/camera/photography";
}
impl Plugin for PhotographyPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _publication = ctx.provide(Arc::new(Photography))?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Settings {
    pub timed: bool,
    pub seconds: u32,
    pub frames: u32,
    pub exr: bool,
    pub resolution: Option<[u32; 2]>,
}
impl Settings {
    pub fn extension(self) -> &'static str {
        if self.exr { "exr" } else { "png" }
    }

    pub fn batch_paths(self, dir: &std::path::Path, count: usize) -> Vec<PathBuf> {
        let ext = self.extension();
        (1..=count)
            .map(|i| dir.join(format!("view-{i:03}.{ext}")))
            .collect()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            timed: false,
            seconds: 60,
            frames: 256,
            exr: false,
            resolution: None,
        }
    }
}

#[derive(Default)]
pub struct Controls {
    pub open: bool,
    pub settings: Settings,
    pub start: bool,
    pub cancel: bool,
    pub paused: bool,
    pub batch: bool,
    /// 默认仅裁主射线；勾选后单张和机位批次都使用独立几何。
    pub physical_clips: bool,
    pub preparing: bool,
    pub open_cuts: usize,
    pub sequence: (usize, usize),
    pub recall: Option<CameraEdit>,
    pub lens_dragging: Option<egui::Id>,
    pub progress: Option<(u64, u64)>,
    pub page_progress: Option<crate::render_session::PageProgress>,
    pub displayed: Option<Stamp>,
    pub display_only: bool,
    pub notice: Option<&'static str>,
    pub ready: bool,
    pub status: String,
    pub write_status: String,
    // 后续成功的回执不得掩盖本批次中先前的失败。错误留到手动确认。
    pub write_failure: Option<String>,
}
impl Controls {
    pub fn written(&mut self, message: String, failed: bool) {
        if failed {
            self.write_status.clear();
            self.write_failure = Some(message);
        } else {
            self.write_status = message;
        }
    }
    // 只合并同一控件、同一次拖动中真正改变数值的帧。手输回车、预设和重置各自可撤销。
    fn field(
        &mut self,
        response: egui::Response,
        changed: bool,
        edit: impl FnOnce(bool) -> CameraEdit,
    ) {
        let id = response.id;
        if response.drag_started() || (!response.dragged() && self.lens_dragging == Some(id)) {
            self.lens_dragging = None;
        }
        // 输入框正在打字时，文本已经改变，但数值尚未提交。
        if changed {
            let continuing = self.lens_dragging == Some(id) && response.dragged();
            self.lens_dragging = response.dragged().then_some(id);
            self.recall = Some(edit(continuing));
        }
    }

    fn lens_controls(&mut self, ui: &mut egui::Ui, camera: Orbit) {
        let lens = |vertical_fov, focal_mm, near_clip, continuing| CameraEdit::Lens {
            vertical_fov,
            focal_mm,
            near_clip,
            continuing,
        };
        // 单击编辑后不改字就离开，也不能把精确镜头四舍五入到拖动步长。
        let shortest = |value: f64, _: std::ops::RangeInclusive<usize>| (value as f32).to_string();
        let mut mm = camera.focal_mm();
        let mut fov = camera.vertical_fov();
        let mut near = camera.near_clip();
        egui::Grid::new("photo-lens").num_columns(3).spacing([8., 5.]).show(ui, |ui| {
            ui.label("焦距").on_hover_text("按 24 mm 片高换算，与垂直视角联动。拖动调节，单击可输入精确值。");
            let r = ui.add(egui::DragValue::new(&mut mm).speed(0.1).suffix(" mm")
                .range(Orbit::focal_range()).custom_formatter(shortest).update_while_editing(false));
            self.field(r, mm != camera.focal_mm(), |c| lens(None, Some(mm), None, c));
            ui.small("片高 24 mm");
            ui.end_row();
            ui.label("垂直视角");
            let r = ui.add(egui::DragValue::new(&mut fov).speed(0.1).suffix("°")
                .range(Orbit::FOV_MIN..=Orbit::FOV_MAX).custom_formatter(shortest).update_while_editing(false));
            self.field(r, fov != camera.vertical_fov(), |c| lens(Some(fov), None, None, c));
            if ui.small_button("重置视角").on_hover_text("恢复 45°，保留近裁与相机位姿").clicked() {
                self.recall = Some(lens(Some(Orbit::FOV), None, None, false));
            }
            ui.end_row();
            let help = "从眼点沿光轴量到裁剪平面的距离。只裁掉镜头前景，几何仍参与遮光和反弹。单击可输入精确米数。";
            ui.label("近裁平面").on_hover_text(help);
            let r = ui.add(egui::DragValue::new(&mut near).speed(0.01).suffix(" m")
                .range(Orbit::NEAR..=Orbit::USD_FAR.next_down())
                .custom_formatter(shortest)
                .update_while_editing(false)).on_hover_text(help);
            self.field(r, near != camera.near_clip(), |c| lens(None, None, Some(near), c));
            if ui.small_button("重置近裁").on_hover_text(format!("恢复 {} m，不改变焦距和位姿", Orbit::NEAR)).clicked() {
                self.recall = Some(lens(None, None, Some(Orbit::NEAR), false));
            }
            ui.end_row();
        });
        ui.horizontal_wrapped(|ui| {
            for preset in [16., 24., 35., 50., 85.] {
                if ui.button(format!("{preset} mm")).clicked() {
                    self.recall = Some(lens(None, Some(preset), None, false));
                }
            }
        });
    }

    fn clip_controls(&mut self, ui: &mut egui::Ui, world: &mut bevy_ecs::world::World) {
        use rayweft_view::{camera::ClipSet, transforms::clips::choices};
        let rows = choices(world);
        let scope = world
            .get_resource::<Views>()
            .map(|v| v.current_clips().clone())
            .unwrap_or_default();
        if rows.is_empty() && scope.ids().is_none() {
            return;
        }
        let count = rows.iter().filter(|r| scope.includes(r.0)).count();
        let title = if scope.ids().is_none() {
            "独立裁剪框 · 跟随场景".to_owned()
        } else {
            format!("独立裁剪框 · 引用 {count} 个")
        };
        egui::CollapsingHeader::new(title)
            .id_salt("shot-clip-set")
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .selectable_label(scope.ids().is_none(), "跟随场景")
                        .clicked()
                    {
                        self.recall = Some(CameraEdit::Clips(ClipSet::default()));
                    }
                    if ui
                        .selectable_label(scope.ids().is_some() && count == 0, "不使用")
                        .clicked()
                    {
                        self.recall = Some(CameraEdit::Clips(ClipSet::empty(world)));
                    }
                });
                ui.small("勾选后固定名单，记住机位时一起保存。框的开关与位置仍由场景控制。");
                for (id, label, enabled) in &rows {
                    let mut checked = scope.includes(*id);
                    let suffix = if *enabled { "" } else { "（已停用）" };
                    let text = format!("{label} · #{}{suffix}", id.index());
                    if ui.checkbox(&mut checked, text).changed() {
                        let ids = rows
                            .iter()
                            .map(|r| r.0)
                            .filter(|e| if e == id { checked } else { scope.includes(*e) })
                            .collect();
                        match ClipSet::only(world, ids) {
                            Ok(set) => self.recall = Some(CameraEdit::Clips(set)),
                            Err(e) => self.status = e.to_string(),
                        }
                    }
                }
            });
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        view: Option<(Orbit, [u32; 2])>,
        world: &mut bevy_ecs::world::World,
        preparing_views: bool,
    ) {
        let ready = self.ready;
        egui::ScrollArea::vertical().show(ui,|ui|{
                if preparing_views {
                    ui.label("正在准备机位和截面 · 不计入采样预算");
                    if ui.button("取消出图").clicked() {
                        self.cancel = true;
                    }
                    return;
                }
                let Some((camera, [w, h])) = view else {
                    ui.label("请先打开模型");
                    return;
                };
                ui.strong(format!("当前镜头 · {w} × {h}"));
                if let Some(message) = self.write_failure.as_ref() {
                    ui.colored_label(egui::Color32::LIGHT_RED, message);
                    if ui.small_button("知道了").clicked() { self.write_failure = None; }
                }
                if !self.write_status.is_empty() { ui.label(&self.write_status); }
                if let Some(notice) = self.notice { ui.small(notice); }
                if self.open_cuts > 0 {
                    ui.colored_label(egui::Color32::YELLOW, format!("本批次有 {} 处非薄壁透射实例切口未封闭，折射可能受影响。", self.open_cuts));
                }
                if let Some(s) = self.displayed {
                    ui.small(format!("任务 {} · 版本 {} · 同机位 {} 帧 · {}", s.task,s.version,s.accumulated,if s.complete {"最终成片"} else {"阶段成片"}));
                }
                if let Some((done, total)) = self.progress {
                    let caption = if self.paused {
                        "已暂停积分".to_string()
                    } else if self.preparing {
                        "准备真实裁剪场景 · 不计入采样预算".to_string()
                    } else if self.settings.timed {
                        format!("正在积分 {:.1} / {} 秒",done as f64/1000.,total/1000)
                    } else {
                        format!("正在积分 {done} / {total}")
                    };
                    ui.add(egui::ProgressBar::new(done as f32 / total as f32).text(caption));
                    if let Some(stage) = self.page_progress { ui.small(stage.to_string()); }
                    ui.label(format!("第 {} / {} 张", self.sequence.0, self.sequence.1));
                    ui.small("出图机位已锁定。更换场景或修改材质、灯光将取消后续出图，已完成文件保留。");
                    if ui
                        .button(if self.paused {
                            "继续渲染"
                        } else {
                            "暂停渲染"
                        })
                        .clicked()
                    {
                        self.paused = !self.paused;
                    }
                    if ui.button("取消出图").clicked() {
                        self.cancel = true;
                    }
                    return;
                }
                self.lens_controls(ui, camera);
                self.clip_controls(ui, world);
                let mut resource = world.get_resource_or_init::<Views>();
                let views = &mut *resource;
                ui.separator();
                if ui.button("＋ 记住当前机位").clicked()
                    && let Err(e) = views.remember(camera, w as f32 / h as f32)
                {
                    self.status = e.to_string();
                }
                let mut remove = None;
                egui::ScrollArea::vertical()
                    .max_height(115.)
                    .show(ui, |ui| {
                        for (i, frame) in views.shots().iter().enumerate() {
                            let pose = match frame.restore(camera) {
                                Ok(pose) => pose,
                                Err(e) => {
                                    ui.label(format!("机位 {}：{e}", i + 1));
                                    continue;
                                }
                            };
                            ui.horizontal(|ui| {
                                if ui
                                    .selectable_label(
                                        frame.matches(camera) && frame.clips() == views.current_clips(),
                                        format!("机位 {} · {:.1} mm · {:.2}:1", i + 1, pose.focal_mm(), frame.aspect_ratio),
                                    )
                                    .on_hover_text(format!("垂直视角 {:.3}° · 近裁 {} m", frame.vertical_fov, frame.near_clip()))
                                    .clicked()
                                {
                                    self.recall = Some(CameraEdit::Bookmark(frame.clone()));
                                }
                                if ui.button("移除").clicked() {
                                    remove = Some(i + 1);
                                }
                            });
                        }
                    });
                if let Some(i) = remove && let Err(e) = views.remove(i) {
                    self.status = e.to_string();
                }
                ui.small("机位随 USD 模型保存。切换时保持垂直视角，批量使用下方统一画幅。");
                ui.separator();
                ui.strong("输出画幅");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("跟随视口").clicked() {
                        self.settings.resolution = None;
                    }
                    for (label, dim) in [
                        ("720p", [1280, 720]),
                        ("1080p", [1920, 1080]),
                        ("1440p", [2560, 1440]),
                        ("4K",[3840,2160]),("8K",[7680,4320]),("16K",[15360,8640]),("20K",[20480,11520]),
                        ("方图", [1536, 1536]),
                    ] {
                        if ui.button(label).clicked() {
                            self.settings.resolution = Some(dim);
                        }
                    }
                });
                let mut dim = self.settings.resolution.unwrap_or([w, h]);
                ui.horizontal(|ui| {
                    let x = ui
                        .add(egui::DragValue::new(&mut dim[0]).range(1..=32768))
                        .changed();
                    ui.label("×");
                    let y = ui
                        .add(egui::DragValue::new(&mut dim[1]).range(1..=32768))
                        .changed();
                    let swap = ui.button("横竖互换").clicked();
                    if swap {
                        dim.swap(0, 1);
                    }
                    if x || y || swap {
                        self.settings.resolution = Some(dim);
                    }
                });
                let tiled = crate::render_session::needs_tiles(dim);
                let valid=dim.iter().all(|n|*n>0 && *n<=32768) && !((tiled || self.settings.exr) && self.display_only);
                if tiled {
                    if self.display_only { ui.label("增强插件没有跨块历史，请调小画幅或关闭增强后重新预览。"); }
                    else { ui.small("全幅分块 · 仅展示覆盖全图的版本。按时间出图至少完成一轮，可能超过预算。请预留临时磁盘空间。"); }
                }
                if dim[0] as u64 * h as u64 != dim[1] as u64 * w as u64 {
                    ui.small("画幅比例已改变，保持垂直视角，左右取景范围会变化。");
                }
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.settings.timed,false,"按帧数");
                    ui.selectable_value(&mut self.settings.timed,true,"按时间");
                });
                if self.settings.timed {
                    ui.horizontal(|ui| {
                        ui.label("每个机位采样");
                        ui.add(egui::DragValue::new(&mut self.settings.seconds).range(1..=u32::MAX).suffix(" 秒"));
                    });
                    ui.small("不含暂停与保存。到时停止提交，已提交的工作仍需完成。");
                } else {
                ui.horizontal_wrapped(|ui| {
                    for (name, n) in [
                        ("草稿 16", 16),
                        ("标准 64", 64),
                        ("精细 256", 256),
                        ("长采样 1024", 1024),
                    ] {
                        if ui.button(name).clicked() {
                            self.settings.frames = n;
                        }
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("采样帧数");
                    ui.add(egui::DragValue::new(&mut self.settings.frames).range(1..=16777216));
                });
                }
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.settings.exr, false, "PNG · sRGB");
                    ui.selectable_value(&mut self.settings.exr, true, "EXR · RGB32F");
                });
                ui.checkbox(&mut self.physical_clips, "真实裁剪 · 同时影响光照");
                if self.physical_clips {
                    ui.small("按每张机位的框重新建场，影响阴影、反射、折射及间接光。每张从零积分，不改编辑场景；不自动封口。");
                } else {
                    ui.small("只裁画面，框外几何仍参与照明。帧数为新增预算，兼容的预览历史继续累积。");
                }
                if self.display_only {
                    ui.label("当前成片仅提供显示图，不能另存为可重放的线性 HDR。");
                } else {
                    ui.small("PNG 保存当前显示效果；EXR 保留同一版本显示变换前的线性 HDR。原始积分请使用无头诊断导出。");
                }
                if ui
                    .add_enabled(
                        ready && valid && self.recall.is_none(),
                        egui::Button::new("选择保存位置并渲染…"),
                    )
                    .clicked()
                {
                    self.batch = false;
                    self.start = true;
                }
                if ui
                    .add_enabled(
                        ready && valid && !views.shots().is_empty() && self.recall.is_none(),
                        egui::Button::new(format!("批量渲染已记住的 {} 个机位…", views.shots().len())),
                    )
                    .clicked()
                {
                    self.batch = true;
                    self.start = true;
                }
                if !ready && self.notice.is_none() {
                    ui.label("请等待硬件光追就绪并保持开启");
                }
                ui.label(&self.status);
            });
    }
}

/// 摄影仅持有冻结的请求、额外预算及目的地。它不能读写渲染内核。
pub struct Shot {
    clock: ShotClock,
    pub request: Request,
    pub done: u32,
    index: usize,
    pending: std::collections::VecDeque<(FrozenView, Target)>,
    settings: Settings,
    target: Target,
}

impl Photography {
    pub fn batch(
        &self,
        session: &RenderSession,
        size: [u32; 2],
        settings: Settings,
        dir: PathBuf,
        views: Vec<FrozenView>,
    ) -> Result<Shot> {
        let targets = settings
            .batch_paths(&dir, views.len())
            .into_iter()
            .map(Target::new_file)
            .collect::<Result<_>>()?;
        self.schedule(session, size, settings, views, targets)
    }

    pub fn start(
        &self,
        session: &RenderSession,
        view: FrozenView,
        size: [u32; 2],
        settings: Settings,
        path: PathBuf,
    ) -> Result<Shot> {
        self.schedule(
            session,
            size,
            settings,
            vec![view],
            vec![Target::new_file(path)?],
        )
    }

    /// 机位与已确认目标按同一顺序进入队列；提交时不再根据扩展名推测或改名。
    pub fn schedule(
        &self,
        session: &RenderSession,
        size: [u32; 2],
        settings: Settings,
        views: Vec<FrozenView>,
        targets: Vec<Target>,
    ) -> Result<Shot> {
        ensure!(views.len() == targets.len(), "机位和保存位置数量不符");
        let mut pending: std::collections::VecDeque<_> = views.into_iter().zip(targets).collect();
        let (view, target) = pending.pop_front().context("没有机位")?;
        ensure!(
            (1..=1 << 24).contains(&settings.frames) && (!settings.timed || settings.seconds > 0),
            "采样帧数或时间超出范围"
        );
        let size = settings.resolution.unwrap_or(size);
        let plan = session.output_plan(view, size, settings.exr)?;
        let limit = if settings.timed {
            1 << 24
        } else {
            settings.frames
        };
        let paging =
            crate::render_session::Paging::select(size, None, false, limit, settings.timed);
        let request = Request::new(plan, paging, target.directory());
        Ok(Shot {
            request,
            index: 1,
            pending,
            clock: ShotClock::default(),
            done: 0,
            settings,
            target,
        })
    }
}

// 任务时钟只在积分期间运行；先导、显式暂停、等待增强与保存配额时冻结。
#[derive(Default)]
struct ShotClock {
    started: Option<std::time::Instant>,
    elapsed: std::time::Duration,
    ms: u64,
}
impl ShotClock {
    fn update(&mut self, now: std::time::Instant, paused: bool) {
        if let Some(t) = self.started.take() {
            self.elapsed += now.saturating_duration_since(t);
        }
        self.ms = self.elapsed.as_millis() as u64;
        if !paused {
            self.started = Some(now);
        }
    }
}

impl Shot {
    /// 一次只推进一个整帧或工作窗。先导不占计时预算，部分工作窗不改变已发布进度。
    pub fn submit(
        &mut self,
        session: &mut RenderSession,
        trace: &mut rayweft_view::trace::Trace,
        state: crate::render_session::DisplayState,
        pass: Option<&mut Box<dyn rayweft_render_device_api::FramePass>>,
    ) -> Result<Option<u32>> {
        let warming = session.warming(&self.request);
        self.begin_tick(warming);
        let ready = session.advance(&mut trace.core, &self.request, self.done, state, pass)?;
        if let Some(next) = ready {
            self.done = next;
        }
        self.tick(warming);
        Ok(ready)
    }

    fn begin_tick(&mut self, paused: bool) {
        if paused || self.clock.started.is_none() {
            self.tick(paused);
        }
    }
    pub fn tick(&mut self, paused: bool) {
        if self.settings.timed {
            self.clock.update(std::time::Instant::now(), paused);
        }
    }
    pub fn finished(&self) -> bool {
        if self.settings.timed {
            self.clock.ms >= u64::from(self.settings.seconds) * 1000 || self.done >= 1 << 24
        } else {
            self.done >= self.settings.frames
        }
    }
    pub fn sequence(&self) -> (usize, usize) {
        (self.index, self.index + self.pending.len())
    }
    pub fn progress(&self) -> (u64, u64) {
        if self.settings.timed {
            (self.clock.ms, u64::from(self.settings.seconds) * 1000)
        } else {
            (self.done.into(), self.settings.frames.into())
        }
    }
    pub fn advance(&mut self) -> bool {
        let Some((view, target)) = self.pending.pop_front() else {
            return false;
        };
        // 批次创建时已确保所有相机共用目标目录和预算。
        self.request = Request::new(
            self.request.plan.retarget(view, self.request.plan.size),
            self.request.mode(),
            target.directory(),
        );
        self.index += 1;
        self.done = 0;
        self.clock = ShotClock::default();
        self.target = target;
        true
    }
}

#[cfg(test)]
#[path = "../tests/unit/photography.rs"]
mod tests;

#[cfg(test)]
#[path = "../tests/unit/photography_clips.rs"]
mod clip_tests;
