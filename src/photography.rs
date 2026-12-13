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
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            frames: 64,
            exr: false,
            ev: 0.,
        }
    }
}
#[derive(Default)]
pub struct Controls {
    pub open: bool,
    pub settings: Settings,
    pub start: bool,
    pub cancel: bool,
    pub recall: Option<Orbit>,
    pub progress: Option<(u32, u32)>,
    pub status: String,
    shots: Vec<Orbit>,
}
impl Controls {
    pub fn show(&mut self, ctx: &egui::Context, view: Option<(Orbit, [u32; 2])>, ready: bool) {
        egui::Window::new("摄像出图")
            .open(&mut self.open)
            .default_width(320.)
            .resizable(false)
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
                    ui.small("移动镜头、调整场景或改变窗口尺寸会取消本次出图。");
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
                ui.small("机位仅在当前模型会话保留；构图比例跟随视口。");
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
                ui.small("直接累积路径样本，不含界面、显示滤镜或神经增强。");
                if ui
                    .add_enabled(
                        ready && self.recall.is_none(),
                        egui::Button::new("选择保存位置并渲染…"),
                    )
                    .clicked()
                {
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
    pub done: u32,
    pub settings: Settings,
    pub film: SampleFilm,
    pub size: [u32; 2],
    path: PathBuf,
}
impl Photography {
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
        let film = SampleFilm::new(&trace.core.g.device, size, false)?;
        trace.core.path_film = true;
        trace.core.reset_history();
        Ok(Shot {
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
    pub fn save(self, trace: &Trace) -> Result<String> {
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
