//! 摄像出图插件：共享当前场景的逐帧原生 Film，不重载资产、不从显示图反推 HDR。
use crate::sample_film::SampleFilm;
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use rayweft_view::{camera::Orbit, trace::Trace};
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
    pub frames: u32,
    pub exr: bool,
    pub ev: f32,
    pub resolution: Option<[u32; 2]>,
    pub denoise: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            frames: 256,
            denoise: true,
            exr: false,
            ev: 0.,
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
    pub sequence: (usize, usize),
    pub recall: Option<Orbit>,
    pub progress: Option<(u32, u32)>,
    pub status: String,
    pub shots: Vec<Orbit>,
}
impl Controls {
    pub fn show(&mut self, ctx: &egui::Context, view: Option<(Orbit, [u32; 2])>, ready: bool) {
        egui::Window::new("摄像出图")
            .open(&mut self.open)
            .default_width(320.)
            .resizable(true)
            .vscroll(true)
            .show(ctx, |ui| {
                let Some((camera, [w, h])) = view else {
                    ui.label("请先打开模型");
                    return;
                };
                ui.strong(format!(
                    "当前镜头 · {w} × {h} · 垂直视角 {:.1}°",
                    camera.vertical_fov()
                ));
                if let Some((done, total)) = self.progress {
                    ui.add(
                        egui::ProgressBar::new(done as f32 / total as f32)
                            .text(format!("正在积分 {done} / {total}")),
                    );
                    ui.label(format!("第 {} / {} 张", self.sequence.0, self.sequence.1));
                    ui.small("移动镜头、调整场景或改变窗口尺寸会取消后续出图。已完成文件保留。");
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
                    if ui
                        .add(
                            egui::DragValue::new(&mut mm)
                                .speed(0.1)
                                .range(7.0..=274.)
                                .suffix(" mm"),
                        )
                        .changed()
                    {
                        self.recall = camera.with_focal_mm(mm).ok();
                    }
                });
                ui.horizontal(|ui| {
                    for mm in [16., 24., 35., 50., 85.] {
                        if ui.button(format!("{mm} mm")).clicked() {
                            self.recall = camera.with_focal_mm(mm).ok();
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
                                    self.recall = Some(*pose);
                                }
                                if ui.small_button("移除").clicked() {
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
                        .add(egui::DragValue::new(&mut dim[0]).range(64..=4096))
                        .changed();
                    ui.label("×");
                    let y = ui
                        .add(egui::DragValue::new(&mut dim[1]).range(64..=4096))
                        .changed();
                    let swap = ui.button("横竖互换").clicked();
                    if swap {
                        dim.swap(0, 1);
                    }
                    if x || y || swap {
                        self.settings.resolution = Some(dim);
                    }
                });
                let valid =
                    dim[0] as u64 * dim[1] as u64 <= 4194304 || self.settings.resolution.is_none();
                if !valid {
                    ui.colored_label(
                        egui::Color32::LIGHT_RED,
                        "超出整帧预算，请减小尺寸或使用分块脚本",
                    );
                }
                if dim[0] as u64 * h as u64 != dim[1] as u64 * w as u64 {
                    ui.small("画幅比例已改变，保持垂直视角，左右取景范围会变化。");
                }
                ui.horizontal(|ui| {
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
                    ui.add(egui::DragValue::new(&mut self.settings.frames).range(2..=8192));
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.settings.exr, false, "PNG · sRGB");
                    ui.selectable_value(&mut self.settings.exr, true, "EXR · 线性 HDR");
                });
                if !self.settings.exr {
                    ui.add(egui::Slider::new(&mut self.settings.ev, -10.0..=10.0).text("曝光 EV"));
                    ui.small("PNG 按曝光转换至 sRGB，高光超出范围会截白。");
                }
                ui.small("成片：8 跳上限 + 8 次离散透射，关闭快速反弹。保留间接复用。");
                if self.settings.exr {
                    ui.small("EXR 保存未经降噪的线性路径均值。");
                } else {
                    ui.checkbox(
                        &mut self.settings.denoise,
                        "最终降噪 · Open Image Denoise（CPU）",
                    );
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
                if !ready {
                    ui.label("请等待硬件光追就绪并保持开启");
                }
                ui.label(&self.status);
            });
    }
}

pub struct Shot {
    pub camera: Orbit,
    pub original: Orbit,
    previous: (u32, bool, bool, u8, bool),
    pub index: usize,
    pub pending: std::collections::VecDeque<(Orbit, PathBuf)>,
    pub done: u32,
    pub settings: Settings,
    pub film: SampleFilm,
    pub size: [u32; 2],
    path: PathBuf,
}
impl Photography {
    pub fn batch(
        &self,
        trace: &mut Trace,
        original: Orbit,
        size: [u32; 2],
        settings: Settings,
        dir: PathBuf,
        poses: &[Orbit],
    ) -> Result<Shot> {
        let ext = if settings.exr { "exr" } else { "png" };
        let mut jobs = std::collections::VecDeque::new();
        for (i, cam) in poses.iter().enumerate() {
            let path = dir.join(format!("view-{:03}.{ext}", i + 1));
            ensure!(!path.try_exists()?, "{} 已存在，换一个目录", path.display());
            jobs.push_back((*cam, path));
        }
        let (camera, path) = jobs.pop_front().context("没有机位")?;
        let mut job = self.start(trace, camera, size, settings, path)?;
        job.original = original;
        job.pending = jobs;
        Ok(job)
    }
    pub fn start(
        &self,
        trace: &mut Trace,
        camera: Orbit,
        size: [u32; 2],
        settings: Settings,
        path: PathBuf,
    ) -> Result<Shot> {
        ensure!(!path.try_exists()?, "文件已存在，请换一个名称");
        ensure!(
            (2..=8192).contains(&settings.frames) && (-10.0..=10.0).contains(&settings.ev),
            "采样或曝光超出范围"
        );
        let size = settings.resolution.unwrap_or(size);
        ensure!(
            settings.resolution.is_none()
                || (size.iter().all(|n| (64..=4096).contains(n))
                    && u64::from(size[0]) * u64::from(size[1]) <= 4194304),
            "画幅超出整帧预算"
        );
        ensure!(trace.core.g.view_fits(size[0], size[1]), "设备不支持该画幅");
        let film = SampleFilm::new(&trace.core.g.device, size, false)?;
        let core = &mut trace.core;
        let previous = (
            core.bounces,
            core.fast_bounce,
            core.sample_interfaces,
            core.transmission_budget,
            core.path_film,
        );
        core.bounces = 8;
        core.fast_bounce = false;
        core.sample_interfaces = true;
        core.transmission_budget = 8;
        trace.core.path_film = true;
        trace.core.reset_history();
        Ok(Shot {
            previous,
            original: camera,
            index: 1,
            pending: Default::default(),
            camera,
            done: 0,
            settings,
            film,
            size,
            path,
        })
    }
}
fn srgb(v: f32) -> u8 {
    let v = v.clamp(0., 1.);
    let x = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    };
    (255. * x).round() as u8
}
impl Shot {
    pub fn restore(&self, trace: &mut Trace) {
        let core = &mut trace.core;
        (
            core.bounces,
            core.fast_bounce,
            core.sample_interfaces,
            core.transmission_budget,
            core.path_film,
        ) = self.previous;
        core.reset_history();
    }
    pub fn advance(&mut self, trace: &mut Trace) -> Result<bool> {
        let Some((camera, path)) = self.pending.pop_front() else {
            return Ok(false);
        };
        self.film = SampleFilm::new(&trace.core.g.device, self.size, false)?;
        self.done = 0;
        self.camera = camera;
        self.path = path;
        self.index += 1;
        trace.core.reset_history();
        Ok(true)
    }
    pub fn sequence(&self) -> (usize, usize) {
        (self.index, self.index + self.pending.len())
    }
    pub fn save(&self, trace: &Trace) -> Result<String> {
        let [w, h] = self.size;
        let mut layers = self
            .film
            .read(&trace.core.g.device, &trace.core.g.queue, self.done)?;
        let pixels = std::mem::take(&mut layers[0].1);
        drop(layers);
        let mut tmp = tempfile::NamedTempFile::new_in(self.path.parent().context("无目标目录")?)?;
        if self.settings.exr {
            let image = image::Rgb32FImage::from_raw(w, h, pixels).context("画幅不匹配")?;
            image::DynamicImage::ImageRgb32F(image)
                .write_to(tmp.as_file_mut(), image::ImageFormat::OpenExr)?;
        } else {
            let pixels = if self.settings.denoise {
                crate::final_denoise::filter(
                    pixels,
                    [w, h],
                    self.path.parent().context("无目标目录")?,
                )?
            } else {
                pixels
            };
            let gain = self.settings.ev.exp2();
            let image = image::RgbImage::from_raw(
                w,
                h,
                pixels.into_iter().map(|x| srgb(x * gain)).collect(),
            )
            .context("画幅不匹配")?;
            image.write_to(tmp.as_file_mut(), image::ImageFormat::Png)?;
        }
        tmp.persist_noclobber(&self.path)?;
        Ok(format!("已完成 {} 帧：{}", self.done, self.path.display()))
    }
}
