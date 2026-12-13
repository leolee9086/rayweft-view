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
    pub device: crate::final_denoise::Device,
    pub enhanced: bool,
    pub bounces: u32,
    pub fast: bool,
    pub interfaces: bool,
    pub transmission: u8,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            frames: 256,
            enhanced: false,
            bounces: 8,
            fast: false,
            interfaces: true,
            transmission: 8,
            denoise: true,
            device: Default::default(),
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
                    ui.small("移动镜头或调整场景会取消后续出图。已完成文件保留。");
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
                    ui.add(egui::DragValue::new(&mut self.settings.frames).range(1..=16777216));
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.settings.exr, false, "PNG · sRGB");
                    ui.selectable_value(&mut self.settings.exr, true, "EXR · RGB32F");
                });
                ui.horizontal_wrapped(|ui|{
                    ui.label("输出来源");
                    ui.selectable_value(&mut self.settings.enhanced,false,"路径均值");
                    ui.selectable_value(&mut self.settings.enhanced,true,"增强插件末帧");
                });
                if self.settings.enhanced {ui.small("须在视口开启逐帧增强。使用最后一帧插件显示结果（已映射的 8 位颜色），不是 HDR 路径均值。EXR 仍保留该显示范围。");}
                ui.add(egui::DragValue::new(&mut self.settings.ev).speed(0.1).suffix(" EV · 输出曝光"));
                ui.collapsing("路径积分参数", |ui|{
                    ui.add(egui::Slider::new(&mut self.settings.bounces,1..=8).text("反弹上限"));
                    ui.checkbox(&mut self.settings.fast,"快速反弹");
                    ui.checkbox(&mut self.settings.interfaces,"逐界面采样");
                    ui.add_enabled(self.settings.interfaces,egui::Slider::new(&mut self.settings.transmission,0..=16).text("额外离散透射"));
                });
                ui.checkbox(&mut self.settings.denoise,"最终降噪 · Open Image Denoise");
                if self.settings.denoise {
                    use crate::final_denoise::Device;
                    ui.horizontal(|ui|{ui.selectable_value(&mut self.settings.device,Device::Cuda,"CUDA");ui.selectable_value(&mut self.settings.device,Device::Cpu,"CPU");});
                }
                if self.settings.exr {ui.small("要原始积分，请选路径均值、0 EV，并取消最终降噪。");}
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
    pub film: Option<SampleFilm>,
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
            settings.frames > 0
                && settings.frames <= 1 << 24
                && settings.ev.exp2().is_finite()
                && settings.ev.exp2() > 0.,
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
        // 显示输出不需要路径统计缓冲，不能让统计绑定上限决定其可用性。
        let film = (!settings.enhanced)
            .then(|| SampleFilm::new(&trace.core.g.device, size, false))
            .transpose()?;
        let core = &mut trace.core;
        let previous = (
            core.bounces,
            core.fast_bounce,
            core.sample_interfaces,
            core.transmission_budget,
            core.path_film,
        );
        core.bounces = settings.bounces;
        core.fast_bounce = settings.fast;
        core.sample_interfaces = settings.interfaces;
        core.transmission_budget = if settings.interfaces {
            settings.transmission
        } else {
            0
        };
        trace.core.path_film = !settings.enhanced;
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
/// 读取本帧插件交给 Presenter 的 BGRA8，而非交换链（无 UI、无缩放）。
/// 逆 sRGB 仅恢复显示线性，不推测已被映射掉的场景高光。
fn read_enhanced(trace: &Trace, src: &wgpu::Buffer, [w, h]: [u32; 2]) -> Result<Vec<f32>> {
    let size = u64::from(w) * u64::from(h) * 4;
    ensure!(
        src.size() == size && src.usage().contains(wgpu::BufferUsages::COPY_SRC),
        "增强插件未提供可读的整帧显示输出"
    );
    let d = &trace.core.g.device;
    let dst = d.create_buffer(&wgpu::BufferDescriptor {
        label: Some("enhanced photo"),
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut e = d.create_command_encoder(&Default::default());
    e.copy_buffer_to_buffer(src, 0, &dst, 0, size);
    trace.core.g.queue.submit([e.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    dst.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    d.poll(wgpu::PollType::wait_indefinitely())?;
    rx.recv()??;
    let mapped = dst.slice(..).get_mapped_range()?;
    Ok(decode_bgra(&mapped))
}
fn decode_bgra(bytes: &[u8]) -> Vec<f32> {
    let lut: [f32; 256] = std::array::from_fn(|i| {
        let v = i as f32 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|b| [lut[b[2] as usize], lut[b[1] as usize], lut[b[0] as usize]])
        .collect()
}
#[test]
fn enhanced_roundtrip() {
    let mut data = Vec::new();
    for i in 0u8..=255 {
        data.extend([i, 0, 255 - i, 255]);
    }
    let rgb = decode_bgra(&data);
    for (i, p) in rgb.as_chunks::<3>().0.iter().enumerate() {
        assert_eq!(
            [srgb(p[0]), srgb(p[1]), srgb(p[2])],
            [255 - i as u8, 0, i as u8]
        );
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
        if self.film.is_some() {
            self.film = Some(SampleFilm::new(&trace.core.g.device, self.size, false)?);
        }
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
    pub fn save(&self, trace: &Trace, enhanced: Option<&wgpu::Buffer>) -> Result<String> {
        let [w, h] = self.size;
        let dir = self.path.parent().context("无目标目录")?;
        let mut pixels = if self.settings.enhanced {
            read_enhanced(
                trace,
                enhanced.context("本帧没有增强输出；请开启并等待插件就绪")?,
                self.size,
            )?
        } else {
            let mut layers = self.film.as_ref().context("未准备路径统计缓冲")?.read(
                &trace.core.g.device,
                &trace.core.g.queue,
                self.done,
            )?;
            std::mem::take(&mut layers[0].1)
        };
        let mut backend = String::new();
        if self.settings.denoise {
            let (filtered, label) =
                crate::final_denoise::filter(pixels, self.size, dir, self.settings.device)?;
            backend = format!(" · OIDN {label}");
            pixels = filtered;
        }
        let gain = self.settings.ev.exp2();
        if gain != 1. {
            for x in &mut pixels {
                *x *= gain;
                ensure!(x.is_finite(), "曝光后超出浮点范围");
            }
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        if self.settings.exr {
            let image = image::Rgb32FImage::from_raw(w, h, pixels).context("画幅不匹配")?;
            image::DynamicImage::ImageRgb32F(image)
                .write_to(tmp.as_file_mut(), image::ImageFormat::OpenExr)?;
        } else {
            let image = image::RgbImage::from_raw(w, h, pixels.into_iter().map(srgb).collect())
                .context("画幅不匹配")?;
            image.write_to(tmp.as_file_mut(), image::ImageFormat::Png)?;
        }
        tmp.persist_noclobber(&self.path)?;
        Ok(format!(
            "已完成 {} 帧{backend}：{}",
            self.done,
            self.path.display()
        ))
    }
}
