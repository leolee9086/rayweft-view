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
    pub timed: bool,
    pub seconds: u32,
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
            timed: false,
            seconds: 60,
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
impl Settings {
    // 插件末帧仅有已映射的 BGRA8。逆 sRGB 不会还原场景辐亮度，不能送入 HDR 滤波器。
    fn use_hdr_denoise(&self) -> bool {
        self.denoise && !self.enhanced
    }
}

#[test]
fn display_output_never_inherits_hdr_filter() {
    let mut s = Settings::default();
    assert!(s.use_hdr_denoise());
    s.enhanced = true;
    assert!(!s.use_hdr_denoise());
    s.enhanced = false;
    assert!(s.use_hdr_denoise());
    s.denoise = false;
    assert!(!s.use_hdr_denoise());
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
    pub progress: Option<(u64, u64)>,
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
                            .text(if self.settings.timed {format!("正在积分 {:.1} / {} 秒",done as f64/1000.,total/1000)}else{format!("正在积分 {done} / {total}")}),
                    );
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
                let valid=dim.iter().all(|n|*n>0 && *n<=32768) && !(self.settings.timed && crate::photo_tiles::tiled(dim));
                if crate::photo_tiles::tiled(dim){
                    let n=dim[0].div_ceil(crate::photo_tiles::EDGE)*dim[1].div_ceil(crate::photo_tiles::EDGE);
                    if self.settings.timed {ui.label("分块出图请切换到按帧数，保证各块采样量一致。");} else {ui.label(format!("自动分块 · {n} 块 · 每块 {} 帧",self.settings.frames));}
                    if self.settings.exr{ui.small(format!("RGB32F 约 {:.2} GiB",dim[0] as f64 * dim[1] as f64 *12. /1073741824.));}
                    if self.settings.enhanced||self.settings.denoise {ui.small("增强和降噪使用真实重叠邻域，局部推理与全幅推理可能有差异。");}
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
                    ui.small("不含暂停、降噪与保存。到时停止提交，已提交的工作仍需完成。");
                } else {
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
                }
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
                if self.settings.enhanced {
                    ui.small("增强末帧已做显示映射，不再叠加 HDR 降噪。切回路径均值可恢复原降噪设置。");
                } else {
                    ui.checkbox(&mut self.settings.denoise,"最终降噪 · Open Image Denoise");
                }
                if self.settings.use_hdr_denoise() {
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
    clock: ShotClock,
    pub camera: Orbit,
    previous: (u32, bool, bool, u8, bool),
    pub index: usize,
    pub pending: std::collections::VecDeque<(Orbit, PathBuf)>,
    pub done: u32,
    pub settings: Settings,
    pub tiles: Option<crate::photo_tiles::Tiles>,
    pub film: Option<SampleFilm>,
    pub size: [u32; 2],
    path: PathBuf,
}
impl Photography {
    pub fn batch(
        &self,
        trace: &mut Trace,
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
        let full = settings.resolution.unwrap_or(size);
        ensure!(
            !settings.timed || (settings.seconds > 0 && !crate::photo_tiles::tiled(full)),
            "时间模式需要正秒数且为整帧输出"
        );
        ensure!(
            full.iter().all(|n| (1..=32768).contains(n)),
            "输出边长应在1到32768之间"
        );
        let tiles = crate::photo_tiles::tiled(full)
            .then(|| {
                crate::photo_tiles::Tiles::new(&path, full, settings, trace.core.has_film_cache())
            })
            .transpose()?;
        let size = tiles.as_ref().map_or(full, |t| [t.side; 2]);
        ensure!(trace.core.g.view_fits(size[0], size[1]), "设备不支持工作块");
        let film = (!settings.enhanced && tiles.is_none())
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
        trace.core.path_film = tiles.is_some() || !settings.enhanced;
        trace.core.reset_history();
        Ok(Shot {
            previous,
            index: 1,
            pending: Default::default(),
            camera,
            clock: ShotClock::default(),
            done: 0,
            settings,
            tiles,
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
pub(super) fn srgb(v: f32) -> u8 {
    let v = v.clamp(0., 1.);
    let x = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    };
    (255. * x).round() as u8
}
pub enum Preparation {
    Training,
    Ready,
}
// 窗口本身受交换链节流；复用逐帧进度更新，不为计时等待 GPU。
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

#[cfg(test)]
#[test]
fn shot_clock_excludes_pause() {
    let mut c = ShotClock::default();
    let t = std::time::Instant::now();
    let at = |ms| t + std::time::Duration::from_millis(ms);
    c.update(t, false);
    c.update(at(200), true);
    c.update(at(3000), true);
    c.update(at(4000), false);
    c.update(at(4800), false);
    assert_eq!(c.ms, 1000);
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
    pub fn restore(&self, trace: &mut Trace) {
        let core = &mut trace.core;
        if self.tiles.is_some() {
            core.end_film_window();
        }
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
        if let Some(t) = self.tiles.as_ref() {
            self.tiles = Some(crate::photo_tiles::Tiles::new(
                &path,
                t.full(),
                self.settings,
                trace.core.has_film_cache(),
            )?);
            self.film = None;
        } else if self.film.is_some() {
            self.film = Some(SampleFilm::new(&trace.core.g.device, self.size, false)?);
        }
        self.done = 0;
        self.clock = ShotClock::default();
        self.camera = camera;
        self.path = path;
        self.index += 1;
        trace.core.reset_history();
        Ok(true)
    }
    pub fn sequence(&self) -> (usize, usize) {
        (self.index, self.index + self.pending.len())
    }
    pub fn progress(&self) -> (u64, u64) {
        if self.settings.timed {
            return (self.clock.ms, u64::from(self.settings.seconds) * 1000);
        }
        self.tiles
            .as_ref()
            .map_or((self.done.into(), self.settings.frames.into()), |t| {
                t.progress(self.done, self.settings.frames)
            })
    }
    /// 与窗口共用设备、场景和材质。一次只在开始新机位或换块时清屏幕历史。
    pub fn prepare_tile(&mut self, trace: &mut Trace) -> Result<Preparation> {
        let Some(t) = self.tiles.as_mut() else {
            return Ok(Preparation::Ready);
        };
        let core = &mut trace.core;
        if !t.started {
            if t.pilot > 0 {
                core.begin_film_pilot(t.full())?;
            }
            t.started = true;
        }
        if t.pilot > 0 {
            for _ in 0..t.pilot.min(4) {
                core.render(1, |_, _| {});
                t.pilot -= 1;
            }
            if t.pilot == 0 {
                core.freeze_film_cache()?;
            } else {
                return Ok(Preparation::Training);
            }
        }
        if t.begin_once(|origin, full| core.begin_film_window(origin, full))?
            && !self.settings.enhanced
        {
            self.film = Some(SampleFilm::new(&core.g.device, self.size, false)?);
        }
        Ok(Preparation::Ready)
    }
    pub fn save(
        &mut self,
        trace: &Trace,
        enhanced: Option<&wgpu::Buffer>,
    ) -> Result<Option<String>> {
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
        if self.settings.use_hdr_denoise() {
            let (filtered, label) = crate::final_denoise::filter(
                pixels,
                self.size,
                dir,
                self.settings.device,
                self.tiles.is_some(),
            )?;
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
        if let Some(t) = self.tiles.as_mut() {
            if !t.push(&pixels, &self.path)? {
                self.done = 0;
                self.film = None;
                return Ok(None);
            }
            println!("film_window_starts={}", t.window_starts());
            return Ok(Some(format!(
                "已完成 {}×{} · 每块 {} 帧{backend}：{}",
                t.full()[0],
                t.full()[1],
                self.done,
                self.path.display()
            )));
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
        Ok(Some(format!(
            "已完成 {} 帧{backend}：{}",
            self.done,
            self.path.display()
        )))
    }
}
