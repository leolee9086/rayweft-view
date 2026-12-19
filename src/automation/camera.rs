//! 摄影面板和窗口命令都交给实体变换事务；查询不写历史，也不停止播放。
use super::{Action, App, Arc, Commands, Context, Main, Output, SHARED, execute_transform};
use anyhow::{Context as _, Result, ensure};
use rayweft_view::{camera::Orbit, transforms::CameraEdit};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct View {
    /// 当前文档编号。只有此字段时查询当前机位。
    document: u64,
    /// 世界位置，米。
    eye: Option<[f32; 3]>,
    /// 无滚转时的世界目标点，与 orientation 二选一。
    target: Option<[f32; 3]>,
    /// 相机局部到世界的单位四元数 xyzw，局部 -Z 向前、+Y 向上。
    orientation: Option<[f32; 4]>,
    /// 与 orientation 一同给出，单位米。
    orbit_distance: Option<f32>,
    /// 垂直视角，5–120 度。
    vertical_fov: Option<f32>,
    /// 按 24 mm 片高换算，不能同时指定 vertical_fov。
    focal_mm: Option<f32>,
}

impl View {
    fn edit(&self, camera: Orbit) -> Result<Option<CameraEdit>> {
        let with_lens = match (self.vertical_fov, self.focal_mm) {
            (None, None) => camera,
            (Some(fov), None) => camera.with_vertical_fov(fov)?,
            (None, Some(mm)) => camera.with_focal_mm(mm)?,
            _ => anyhow::bail!("请只指定 vertical_fov 或 focal_mm"),
        };
        let shot = with_lens.with_world_view(
            self.eye,
            self.target,
            self.orientation,
            self.orbit_distance,
        )?;
        if self.eye.is_some() {
            Ok(Some(CameraEdit::Recall(shot)))
        } else if self.vertical_fov.is_some() || self.focal_mm.is_some() {
            Ok(Some(CameraEdit::Lens {
                vertical_fov: shot.vertical_fov(),
                continuing: false,
            }))
        } else {
            Ok(None)
        }
    }

    fn run(self, app: &mut App) -> Result<Output> {
        let model = app.active.as_ref().context("等待文档")?;
        ensure!(model.id == self.document, "文档已切换");
        let mut result = if let Some(change) = self.edit(model.camera)? {
            let Output::Json(status) = submit(app, self.document, change)? else {
                anyhow::bail!("机位事务未返回状态");
            };
            status
        } else {
            json!({"document":self.document})
        };
        let cam = app.active.as_ref().context("等待文档")?.camera;
        // view 可直接并入无头出图请求；不会同时带上互斥的 target 或 focal_mm。
        result["view"] = json!({
            "eye": cam.eye().to_array(), "orientation": cam.rotation().to_array(),
            "orbit_distance": cam.distance(), "vertical_fov": cam.vertical_fov(),
        });
        result["focal_mm"] = json!(cam.focal_mm());
        Ok(Output::Json(result))
    }
}

pub(crate) fn submit(app: &mut App, document: u64, edit: CameraEdit) -> Result<Output> {
    let api = app.transforms.clone();
    execute_transform(app, document, &api, Action::Camera(edit))
}

pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    bus.register(
        ctx,
        "camera_view",
        "查询或设置当前文档的世界机位和焦距。仅 document 查询；返回的 view 可直接用于无头出图。",
        SHARED,
        move |p: View| {
            let h = h.clone();
            async move { h.ask(move |app| p.run(app)).await }
        },
    )
}
