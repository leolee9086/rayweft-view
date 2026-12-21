//! 摄像出图：只调度额外的采样工作并分发已发布的成片。
mod writer;
pub(crate) use writer::{Receipt,Writer};
use crate::render_session::{RenderResult,RenderSession,Request,Stamp};
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use rayweft_view::{camera::Orbit,transforms::CameraEdit};
use std::{convert::Infallible, path::PathBuf, sync::Arc};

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
    pub resolution: Option<[u32;2]>,
}
impl Default for Settings {
    fn default() -> Self {
        Self { timed:false, seconds:60, frames:256, exr:false, resolution:None }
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
    pub sequence: (usize, usize),
    pub recall: Option<CameraEdit>,
    // 每次焦距拖动的第一个有效改动开启新事务，按下但未改变数值时不建记录。
    pub lens_dragging: bool,
    pub progress: Option<(u64, u64)>,
    pub page_progress: Option<crate::render_session::PageProgress>,
    pub displayed: Option<Stamp>,
    pub display_only: bool,
    pub notice: Option<&'static str>,
    pub view: Option<(Orbit,[u32;2])>,
    pub ready: bool,
    pub status: String,
    pub write_status: String,
    // 后续成功的回执不得掩盖本批次中先前的失败。错误留到手动确认。
    pub write_failure: Option<String>,
    pub shots: Vec<Orbit>,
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
    fn lens(&mut self, camera: Orbit, mm: f32, continuing: bool) {
        match camera.with_focal_mm(mm) {
            Ok(cam) => self.recall = Some(CameraEdit::Lens {
                vertical_fov: cam.vertical_fov(),
                continuing,
            }),
            Err(err) => self.status = err.to_string(),
        }
    }

    pub fn show(&mut self, ui:&mut egui::Ui, view: Option<(Orbit, [u32; 2])>, ready: bool) {
egui::ScrollArea::vertical().show(ui,|ui|{
                let Some((camera, [w, h])) = view else {
                    ui.label("请先打开模型");
                    return;
                };
                ui.strong(format!(
                    "当前镜头 · {w} × {h} · 垂直视角 {:.1}°",
                    camera.vertical_fov()
                ));
                if let Some(message) = self.write_failure.as_ref() {
                    ui.colored_label(egui::Color32::LIGHT_RED, message);
                    if ui.small_button("知道了").clicked() { self.write_failure = None; }
                }
                if !self.write_status.is_empty() { ui.label(&self.write_status); }
                if let Some(notice) = self.notice { ui.small(notice); }
                if let Some(s) = self.displayed {
                    ui.small(format!("任务 {} · 版本 {} · 同机位 {} 帧 · {}", s.task,s.version,s.accumulated,if s.complete {"最终成片"} else {"阶段成片"}));
                }
                if let Some((done, total)) = self.progress {
                    ui.add(
                        egui::ProgressBar::new(done as f32 / total as f32)
                            .text(if self.settings.timed {format!("正在积分 {:.1} / {} 秒",done as f64/1000.,total/1000)}else{format!("正在积分 {done} / {total}")}),
                    );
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
                let mut mm = camera.focal_mm();
                ui.horizontal(|ui| {
                    ui.label("焦距（24 mm 片高）");
                    let response = ui.add(
                        egui::DragValue::new(&mut mm)
                            .speed(0.1)
                            .range(7.0..=274.)
                            .suffix(" mm"),
                    );
                    if response.drag_started() {
                        self.lens_dragging = false;
                    }
                    if response.changed() {
                        self.lens(camera, mm, self.lens_dragging);
                        self.lens_dragging = true;
                    }
                    if !response.dragged() {
                        self.lens_dragging = false;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for mm in [16., 24., 35., 50., 85.] {
                        if ui.button(format!("{mm} mm")).clicked() {
                            self.lens(camera, mm, false);
                        }
                    }
                });
                if ui.button("＋ 记住当前机位").clicked() {
                    self.shots.push(camera);
                }
                let mut remove = None;
                egui::ScrollArea::vertical()
                    .max_height(115.)
                    .show(ui, |ui| {
                        for (i, pose) in self.shots.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui
                                    .selectable_label(
                                        *pose == camera,
                                        format!("机位 {} · {:.1} mm", i + 1, pose.focal_mm()),
                                    )
                                    .clicked()
                                {
                                    self.recall = Some(CameraEdit::Recall(*pose));
                                }
                                if ui.button("移除").clicked() {
                                    remove = Some(i);
                                }
                            });
                        }
                    });
                if let Some(i) = remove {
                    self.shots.remove(i);
                }
                ui.small("机位仅在当前模型会话保留，批量使用同一画幅与输出设置。");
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
                ui.small("帧数是本次新增预算。沿用视口的积分、重建和显影，兼容的历史继续累积。");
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
                        ready && valid && !self.shots.is_empty() && self.recall.is_none(),
                        egui::Button::new(format!("批量渲染已记住的 {} 个机位…", self.shots.len())),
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
    pending: std::collections::VecDeque<(Orbit,PathBuf)>,
    settings: Settings,
    path: PathBuf,
}

impl Photography {
    pub fn batch(&self, session: &RenderSession, size:[u32;2], settings: Settings, dir: PathBuf, poses: &[Orbit]) -> Result<Shot> {
        let ext = if settings.exr { "exr" } else { "png" };
        let mut jobs = std::collections::VecDeque::new();
        for (i, camera) in poses.iter().enumerate() {
            let path = dir.join(format!("view-{:03}.{ext}", i+1));
            ensure!(!path.try_exists()?, "{} 已存在，换一个目录",path.display());
            jobs.push_back((*camera,path));
        }
        let (camera,path) = jobs.pop_front().context("没有机位")?;
        let mut shot = self.start(session,camera,size,settings,path)?;
        shot.pending = jobs;
        Ok(shot)
    }

    pub fn start(&self, session:&RenderSession, camera: Orbit, size:[u32;2], settings:Settings, path:PathBuf) -> Result<Shot> {
        ensure!(!path.try_exists()?, "文件已存在，请换一个名称");
        ensure!((1..=1<<24).contains(&settings.frames) && (!settings.timed || settings.seconds>0), "采样帧数或时间超出范围");
        let size = settings.resolution.unwrap_or(size);
        let plan = session.output_plan(size,settings.exr)?.retarget(camera,size);
        let limit = if settings.timed { 1 << 24 } else { settings.frames };
        let paging = crate::render_session::Paging::select(size,None,false,limit,settings.timed);
        let request = Request::new(plan,paging,path.parent().context("没有目标目录")?);
        Ok(Shot { request,index:1,pending:Default::default(),clock:ShotClock::default(),done:0,settings,path })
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
    pub fn begin_tick(&mut self, paused: bool) {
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
    pub fn sequence(&self) -> (usize,usize) {
        (self.index,self.index+self.pending.len())
    }
    pub fn progress(&self) -> (u64,u64) {
        if self.settings.timed { (self.clock.ms,u64::from(self.settings.seconds)*1000) }
        else { (self.done.into(),self.settings.frames.into()) }
    }
    pub fn advance(&mut self) -> bool {
        let Some((pose,path))=self.pending.pop_front() else { return false; };
        // 批次创建时已确保所有相机共用目标目录和预算。
        self.request = Request::new(self.request.plan.retarget(pose,self.request.plan.size),
            self.request.mode(), path.parent().expect("批次目标目录"));
        self.index+=1;
        self.done=0;
        self.clock=ShotClock::default();
        self.path=path;
        true
    }
}

#[cfg(test)]
#[path = "../tests/unit/photography.rs"]
mod tests;
