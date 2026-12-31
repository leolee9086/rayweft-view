//! 摄像出图：只调度额外的采样工作并分发已发布的成片。
mod physical;
#[cfg(any(windows, test))]
mod views;
pub(crate) use physical::{ActiveShot, Built, SceneBuilder};
#[cfg(any(windows, test))]
pub(crate) use views::{PhotoViews, Preparation};
/// 全景：六面同源成片合成 2:1 等距柱状。
pub(crate) mod panorama;
mod writer;
use crate::render_session::{FrozenView, RenderResult, RenderSession, Request, Stamp};
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use rayweft_output::Target;
use rayweft_view::{
    camera::{Exposure, ExposureMode, Orbit, Views},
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

/// 摄影面板的曝光字段。模式只决定显示哪一行；所有字段都保存在同一个 Exposure 里，
/// 切换模式不会丢失已经调好的光圈、快门或 ISO。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExposureField {
    Ev100,
    Aperture,
    ShutterSeconds,
    Iso,
    Compensation,
}

impl ExposureField {
    fn read(self, exposure: Exposure) -> f32 {
        match self {
            Self::Ev100 => exposure.ev100,
            Self::Aperture => exposure.aperture,
            Self::ShutterSeconds => exposure.shutter_seconds,
            Self::Iso => exposure.iso,
            Self::Compensation => exposure.compensation,
        }
    }

    /// 只替换本字段，其余模式与数值原样保留。
    fn write(self, exposure: Exposure, value: f32) -> Exposure {
        match self {
            Self::Ev100 => Exposure {
                ev100: value,
                ..exposure
            },
            Self::Aperture => Exposure {
                aperture: value,
                ..exposure
            },
            Self::ShutterSeconds => Exposure {
                shutter_seconds: value,
                ..exposure
            },
            Self::Iso => Exposure {
                iso: value,
                ..exposure
            },
            Self::Compensation => Exposure {
                compensation: value,
                ..exposure
            },
        }
    }
}

/// 秒数旁的小字，便于把 0.008 读成 1/125 秒；数值本身仍以秒保存与编辑。
fn shutter_text(seconds: f32) -> String {
    if seconds >= 1. {
        format!("{seconds:.2} 秒")
    } else {
        format!("≈ 1/{:.0} 秒", 1. / seconds)
    }
}

/// 机位列表里提示保存的曝光，与面板当前值、USD 属性及无头回执同名同义。
fn exposure_summary(exposure: Exposure) -> String {
    match exposure.mode {
        ExposureMode::Manual => format!("手动 EV100 {:.2}", exposure.ev100),
        ExposureMode::Physical => format!(
            "物理 f/{:.1} · {} · ISO {:.0}（等效 EV100 {:.2}）",
            exposure.aperture,
            shutter_text(exposure.shutter_seconds),
            exposure.iso,
            exposure.manual_ev100()
        ),
        ExposureMode::Auto => format!("自动测光 · 补偿 {:+.2} EV", exposure.compensation),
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
    /// 全景：六面同源成片合成 2:1 等距柱状；此时 `settings.resolution` 是成片画幅而不是每面画幅。
    pub panorama: bool,
    flat_resolution: Option<[u32; 2]>,
    pub preparing: bool,
    pub open_cuts: usize,
    pub sequence: (usize, usize),
    pub recall: Option<CameraEdit>,
    pub remove: Option<bevy_ecs::entity::Entity>,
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

    /// 曝光数值控件：有效改动立即提交 CameraEdit::Exposure，不另设应用按钮。
    fn exposure_value(
        &mut self,
        ui: &mut egui::Ui,
        field: ExposureField,
        exposure: Exposure,
        speed: f64,
        range: std::ops::RangeInclusive<f32>,
        suffix: &'static str,
    ) {
        // 单击编辑后不改字就离开，也不能把精确曝光值四舍五入到拖动步长。
        let shortest = |value: f64, _: std::ops::RangeInclusive<usize>| (value as f32).to_string();
        let mut value = field.read(exposure);
        let r = ui.add(
            egui::DragValue::new(&mut value)
                .speed(speed)
                .suffix(suffix)
                .range(range)
                .custom_formatter(shortest)
                .update_while_editing(false),
        );
        self.field(r, value != field.read(exposure), |continuing| {
            CameraEdit::Exposure {
                exposure: field.write(exposure, value),
                continuing,
            }
        });
    }

    fn exposure_controls(&mut self, ui: &mut egui::Ui, camera: Orbit) {
        let exposure = camera.exposure();
        let set = |exposure: Exposure, continuing: bool| CameraEdit::Exposure {
            exposure,
            continuing,
        };
        ui.horizontal_wrapped(|ui| {
            ui.strong("曝光");
            for (mode, label, help) in [
                (
                    ExposureMode::Manual,
                    "手动 EV",
                    "直接指定 EV100；数值越大画面越暗。旧机位默认为手动 EV0。",
                ),
                (
                    ExposureMode::Physical,
                    "光圈 · 快门 · ISO",
                    "按光圈 f 值、快门秒数和 ISO 换算 EV100；等效于手动曝光。",
                ),
                (
                    ExposureMode::Auto,
                    "自动测光",
                    "由引擎按画面测光再叠加曝光补偿；正补偿更亮。",
                ),
            ] {
                if ui
                    .selectable_label(exposure.mode == mode, label)
                    .on_hover_text(help)
                    .clicked()
                    && exposure.mode != mode
                {
                    // 只换模式，已经调好的其他字段原样保留。
                    self.recall = Some(set(Exposure { mode, ..exposure }, false));
                }
            }
        });
        egui::Grid::new("photo-exposure")
            .num_columns(3)
            .spacing([8., 5.])
            .show(ui, |ui| match exposure.mode {
                ExposureMode::Manual => {
                    ui.label("EV100")
                        .on_hover_text("手动曝光值。数值越大画面越暗，旧机位默认为 0。");
                    self.exposure_value(
                        ui,
                        ExposureField::Ev100,
                        exposure,
                        0.05,
                        Exposure::EV100_RANGE,
                        " EV",
                    );
                    ui.small("越大越暗");
                    ui.end_row();
                }
                ExposureMode::Physical => {
                    ui.label("光圈 (f/N)")
                        .on_hover_text("光圈 f 值 = 焦距 / 入瞳直径。数值越小画面越亮。");
                    self.exposure_value(
                        ui,
                        ExposureField::Aperture,
                        exposure,
                        0.05,
                        Exposure::APERTURE_RANGE,
                        "",
                    );
                    ui.small("越小越亮");
                    ui.end_row();
                    ui.label("快门 (秒)")
                        .on_hover_text("快门开启时间，以秒计。时间越长画面越亮。");
                    self.exposure_value(
                        ui,
                        ExposureField::ShutterSeconds,
                        exposure,
                        0.001,
                        Exposure::SHUTTER_SECONDS_RANGE,
                        " s",
                    );
                    ui.small(shutter_text(exposure.shutter_seconds));
                    ui.end_row();
                    ui.label("感光度 (ISO)").on_hover_text("数值越高画面越亮。");
                    self.exposure_value(
                        ui,
                        ExposureField::Iso,
                        exposure,
                        1.,
                        Exposure::ISO_RANGE,
                        "",
                    );
                    ui.small("越高越亮");
                    ui.end_row();
                }
                ExposureMode::Auto => {
                    ui.label("曝光补偿")
                        .on_hover_text("自动测光上的 EV 偏移：正值更亮，负值更暗。");
                    self.exposure_value(
                        ui,
                        ExposureField::Compensation,
                        exposure,
                        0.05,
                        Exposure::COMPENSATION_RANGE,
                        " EV",
                    );
                    ui.small("由引擎测光");
                    ui.end_row();
                }
            });
        ui.horizontal_wrapped(|ui| {
            match exposure.mode {
                ExposureMode::Manual => {
                    ui.small(format!("当前 EV100 {:.2}", exposure.manual_ev100()));
                }
                ExposureMode::Physical => {
                    ui.small(format!("等效 EV100 {:.2}", exposure.manual_ev100()))
                        .on_hover_text("等效 EV100 = log2(N² / t × 100 / ISO)");
                }
                ExposureMode::Auto => {
                    ui.small(format!("自动测光 · 补偿 {:+.2} 档", exposure.compensation));
                }
            }
            if exposure != Exposure::default()
                && ui
                    .small_button("重置曝光")
                    .on_hover_text("恢复手动 EV0 与默认光圈、快门、ISO 和补偿")
                    .clicked()
            {
                self.recall = Some(set(Exposure::default(), false));
            }
        });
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
        let scope = Views::read(world).current_clips().clone();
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
                self.exposure_controls(ui, camera);
                self.clip_controls(ui, world);
                let views = Views::read(world);
                let shots = views.shots();
                ui.separator();
                if ui.push_id(world.id(), |ui| ui.button("＋ 记住当前机位")).inner.clicked() {
                    self.recall = Some(CameraEdit::Remember { camera, aspect: w as f32 / h as f32 });
                }
                egui::ScrollArea::vertical().max_height(115.).show(ui, |ui| {
                    for (i, shot) in shots.iter().enumerate() {
                        ui.push_id((world.id(), shot.id), |ui| ui.horizontal(|ui| {
                            match shot.frame().and_then(|f| Ok((f.restore(camera)?, f))) {
                                Ok((pose, frame)) => {
                                    let text = format!("{} · {:.1} mm · {:.2}:1", shot.name, pose.focal_mm(), frame.aspect_ratio);
                                    if ui.selectable_label(frame.matches(camera) && frame.clips() == views.current_clips(), text)
                                        .on_hover_text(format!("第 {} 个机位 · 垂直视角 {:.3}° · 近裁 {} m · 曝光 {}", i+1, frame.vertical_fov, frame.near_clip(), exposure_summary(frame.exposure))).clicked() {
                                        self.recall = Some(CameraEdit::FromEntity(shot.id));
                                    }
                                }
                                Err(e) => { ui.label(format!("{}：{e}", shot.name)); }
                            }
                            if ui.button("移除").clicked() { self.remove = Some(shot.id); }
                        }));
                    }
                });
                ui.small("机位随 USD 模型保存，包含位姿、镜头、曝光与框名单。切换时保持垂直视角，批量使用下方统一画幅。");
                ui.separator();
                ui.strong("输出画幅");
                if ui.checkbox(&mut self.panorama, "全景 360°×180° · 等距柱状 2:1")
                    .on_hover_text("从镜头眼点拍六个 90° 方形面，合成一张完整球面。画面中心正对镜头的水平朝向，天顶在上。")
                    .changed()
                {
                    if self.panorama {
                        self.flat_resolution = self.settings.resolution;
                        self.settings.resolution = Some([8192, 4096]);
                    } else {
                        self.settings.resolution = self.flat_resolution;
                    }
                }
                if self.panorama {
                    ui.horizontal_wrapped(|ui| {
                        for (label, preset) in [("4K 全景 4096×2048", [4096, 2048]), ("8K 全景 8192×4096", [8192, 4096])] {
                            if ui.button(label).clicked() {
                                self.settings.resolution = Some(preset);
                            }
                        }
                    });
                    ui.small("六个方向依次采样，共用第一面曝光。帧数或时间按每面计算，最后合成一张全景图。");
                } else {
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
                }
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
                let dim = self.settings.resolution.unwrap_or([w, h]);
                let panorama_ok = !self.panorama
                    || (panorama::validate_size(dim).is_ok() && dim[0] <= 8192);
                if self.panorama && !panorama_ok {
                    ui.colored_label(egui::Color32::YELLOW, "全景画幅须为 2:1，范围从 64×32 到 8192×4096");
                }
                let tiled = !self.panorama && crate::render_session::needs_tiles(dim);
                let valid=dim.iter().all(|n|*n>0 && *n<=32768) && !(self.settings.exr && self.display_only) && panorama_ok;
                if tiled {
                    if self.display_only { ui.label("全幅采样后分窗增强 · 输出 PNG，增强进度按工作窗显示。"); }
                    ui.small("全幅分块 · 仅展示覆盖全图的版本。按时间出图至少完成一轮，可能超过预算。请预留临时磁盘空间。");
                }
                if !self.panorama && dim[0] as u64 * h as u64 != dim[1] as u64 * w as u64 {
                    ui.small("画幅比例已改变，保持垂直视角，左右取景范围会变化。");
                }
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.settings.timed,false,"按帧数");
                    ui.selectable_value(&mut self.settings.timed,true,"按时间");
                });
                if self.settings.timed {
                    ui.horizontal(|ui| {
                        ui.label(if self.panorama { "每面采样" } else { "每个机位采样" });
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
                    ui.label(if self.panorama { "每面采样帧数" } else { "采样帧数" });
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
                        ready && valid && !shots.is_empty() && self.recall.is_none() && !self.panorama,
                        egui::Button::new(format!("批量渲染已记住的 {} 个机位…", shots.len())),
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

/// 两种出图入口使用同一眼点、水平前向与 90° 方形画幅。
pub(crate) fn panorama_cameras(
    camera: rayweft_view::camera::Orbit,
) -> Result<Vec<rayweft_view::camera::Orbit>> {
    use panorama as pano;
    let q = camera.rotation();
    // 与无窗口共用同一个六面构造；相机正对天顶或天底时也能给出完整球面。
    let poses = pano::face_poses(
        (q * glam::Vec3::NEG_Z).to_array(),
        (q * glam::Vec3::Y).to_array(),
        [0., 1., 0.],
        camera.eye().to_array(),
        camera.distance(),
    )
    .map_err(anyhow::Error::msg)?;
    let mut cameras = Vec::with_capacity(poses.len());
    for pose in poses {
        let posed = camera
            .with_pose(
                glam::Vec3::from_array(pose.eye),
                glam::Quat::from_array(pose.orientation),
                pose.distance,
            )?
            .with_vertical_fov(pano::FACE_FOV_DEGREES)?;
        cameras.push(posed);
    }
    Ok(cameras)
}

/// 全景任务：六个同源面先各自积分，写入线程在第六面到达后合成 2:1 等距柱状成片。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panorama {
    /// 成片画幅（2:1）。
    pub equirect: [u32; 2],
    /// 每面边长。
    pub side: u32,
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
    pub panorama: Option<Panorama>,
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

    /// 全景：六面共用一个眼点与同一份照明；画幅由等距柱状成片反推，只写一份成片。
    /// 默认平面摄影仍走 `schedule`，两条路径互不改变对方语义。
    pub fn panorama_schedule(
        &self,
        session: &RenderSession,
        settings: Settings,
        views: Vec<FrozenView>,
        targets: Vec<Target>,
    ) -> Result<Shot> {
        let equirect = settings
            .resolution
            .context("全景需要明确的 2:1 等距柱状画幅")?;
        panorama::validate_size(equirect).map_err(anyhow::Error::msg)?;
        ensure!(
            equirect[0] <= 8192,
            "全景宽度上限 8192：六面底片同时驻留内存，每面最多 2048"
        );
        ensure!(views.len() == panorama::FACE_COUNT, "全景需要六个同源面");
        ensure!(targets.len() == 1, "全景只写一份成片");
        ensure!(
            (1..=1 << 24).contains(&settings.frames) && (!settings.timed || settings.seconds > 0),
            "采样帧数或时间超出范围"
        );
        let side = panorama::face_size(equirect);
        let target = targets.into_iter().next().context("没有保存位置")?;
        let mut views = views.into_iter();
        let view = views.next().context("没有机位")?;
        // 其余五面与第一面共用同一份成片位置：面本身不落盘，由写入线程在第六面到达后合成。
        let pending: std::collections::VecDeque<_> =
            views.map(|view| (view, target.clone())).collect();
        let plan = session.output_plan(view, [side, side], settings.exr)?;
        let limit = if settings.timed {
            1 << 24
        } else {
            settings.frames
        };
        let paging =
            crate::render_session::Paging::select([side, side], None, false, limit, settings.timed);
        let request = Request::new(plan, paging, target.directory());
        Ok(Shot {
            request,
            index: 1,
            pending,
            clock: ShotClock::default(),
            done: 0,
            settings,
            target,
            panorama: Some(Panorama { equirect, side }),
        })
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
            panorama: None,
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
        // 程序内无窗口批量与窗口共用同一个曝光锁定入口；分页在首帧前已自行锁定全画幅。
        if self.done == 0 && !session.paging() {
            let paged = self.request.mode().is_some();
            self.request.plan.prepare_exposure(trace, paged)?;
        }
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
        let plan = if self.panorama.is_some() {
            // 同一张全景的后续面继承首面曝光锁，不逐面重新测光。
            let mut plan = self.request.plan.clone();
            plan.view = view;
            plan
        } else {
            self.request.plan.retarget(view, self.request.plan.size)
        };
        self.request = Request::new(plan, self.request.mode(), target.directory());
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
