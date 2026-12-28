//! 摄影面板和窗口命令都交给实体变换事务；查询不写历史，也不停止播放。
use super::{Action, App, Arc, Commands, Context, Main, Output, execute_transform};
use anyhow::{Context as _, Result, ensure};
use rayweft_view::{
    camera::{ClipSet, Exposure, Orbit},
    transforms::CameraEdit,
};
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
    /// 从眼点沿光轴量起的近裁平面（米，≥ 0.00001 且 < 1000000），不移除光照遮挡。
    near_clip: Option<f32>,
    /// 曝光对象：mode（manual/physical/auto）与 ev100、aperture、shutter_seconds、iso、compensation。
    /// 省略时保持当前曝光；给出时整体替换，未写字段按手动 EV0 的默认值补齐。
    exposure: Option<Exposure>,
}

impl View {
    fn has_lens(&self) -> bool {
        self.vertical_fov
            .or(self.focal_mm)
            .or(self.near_clip)
            .is_some()
    }

    fn edit(&self, camera: Orbit) -> Result<Option<CameraEdit>> {
        // 先校验曝光；无效值不得进入历史，也不能只改成功一半。
        let exposure = self
            .exposure
            .map(|exposure| camera.with_exposure(exposure).map(Orbit::exposure))
            .transpose()?;
        if self.eye.is_some()
            || self.target.is_some()
            || self.orientation.is_some()
            || self.orbit_distance.is_some()
        {
            let mut shot = camera
                .with_lens(self.vertical_fov, self.focal_mm, self.near_clip)?
                .with_world_view(self.eye, self.target, self.orientation, self.orbit_distance)?;
            if let Some(exposure) = exposure {
                shot = shot.with_exposure(exposure)?;
            }
            Ok(Some(CameraEdit::Recall(shot)))
        } else if self.has_lens() {
            match exposure {
                // 同时改镜头和曝光时合成一次提交，撤销与重做保持一条历史。
                Some(exposure) => {
                    let shot = camera
                        .with_lens(self.vertical_fov, self.focal_mm, self.near_clip)?
                        .with_exposure(exposure)?;
                    Ok(Some(CameraEdit::Recall(shot)))
                }
                None => Ok(Some(CameraEdit::Lens {
                    vertical_fov: self.vertical_fov,
                    focal_mm: self.focal_mm,
                    near_clip: self.near_clip,
                    continuing: false,
                })),
            }
        } else {
            Ok(exposure.map(|exposure| CameraEdit::Exposure {
                exposure,
                continuing: false,
            }))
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
        result["view"] = view_report(cam);
        result["focal_mm"] = json!(cam.focal_mm());
        Ok(Output::Json(result))
    }
}

/// 与 `CameraOptions`、`--views` 和 `Frame` 共用的机位字段；`exposure` 是同构对象，
/// 原样并入 `render_frame` / 预览参数即可复现同一曝光。
fn view_report(cam: Orbit) -> serde_json::Value {
    json!({
        "eye": cam.eye().to_array(), "orientation": cam.rotation().to_array(),
        "orbit_distance": cam.distance(), "vertical_fov": cam.vertical_fov(),
        "near_clip": cam.near_clip(), "exposure": cam.exposure(),
    })
}

pub(crate) fn submit(app: &mut App, document: u64, edit: CameraEdit) -> Result<Output> {
    let api = app.transforms.clone();
    execute_transform(app, document, &api, Action::Camera(edit))
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Operation {
    List,
    Remember,
    Recall,
    Remove,
    SetClips,
    FollowScene,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Bookmarks {
    document: u64,
    action: Operation,
    /// 仅 recall、remove 指定；从 1 开始，移除后连续重排。
    shot: Option<usize>,
    /// set_clips 必填。当前文档的独立框句柄；[] 表示不使用，follow_scene 恢复跟随。
    clips: Option<Vec<String>>,
}

impl Bookmarks {
    fn run(self, app: &mut App) -> Result<Output> {
        ensure!(!app.loading, "等待场景就绪");
        let model = app.active.as_mut().context("等待文档")?;
        let document = self.document;
        ensure!(model.id == document, "文档已切换");
        match (self.action, self.shot, self.clips) {
            (Operation::List, None, None) => {}
            (Operation::Remember, None, None) => {
                let view = app.view.as_ref().context("等待视口")?;
                let edit = CameraEdit::Remember {
                    camera: model.camera,
                    aspect: crate::viewport_aspect(&view.window),
                };
                submit(app, document, edit)?;
            }
            (operation @ (Operation::Remove | Operation::Recall), Some(n), None) => {
                let id = model._document.views().numbered(n)?.id;
                if matches!(operation, Operation::Remove) {
                    let api = app.transforms.clone();
                    execute_transform(
                        app,
                        document,
                        &api,
                        Action::Delete(id.to_bits().to_string()),
                    )?;
                } else {
                    submit(app, document, CameraEdit::FromEntity(id))?;
                }
            }
            (Operation::SetClips, None, Some(handles)) => {
                let edit = Self::change_clips(&app.transforms, &model._document.world, handles)?;
                submit(app, document, edit)?;
            }
            (Operation::FollowScene, None, None) => {
                submit(app, document, CameraEdit::Clips(ClipSet::default()))?;
            }
            _ => anyhow::bail!(
                "recall/remove 需要 shot，set_clips 需要 clips；其余操作不接受这两个参数"
            ),
        }
        app.windows.refresh("photo");
        let model = app.active.as_ref().context("等待文档")?;
        Self::report(document, model._document.views())
    }

    fn change_clips(
        api: &rayweft_view::transforms::Transforms,
        world: &bevy_ecs::world::World,
        handles: Vec<String>,
    ) -> Result<CameraEdit> {
        let ids = api.resolve_selection(world, handles)?;
        Ok(CameraEdit::Clips(ClipSet::only(world, ids)?))
    }

    fn report(document: u64, views: rayweft_view::camera::Views<'_>) -> Result<Output> {
        let handles = |set: &ClipSet| {
            set.ids().map(|ids| {
                ids.iter()
                    .map(|id| id.to_bits().to_string())
                    .collect::<Vec<_>>()
            })
        };
        let shots = views
            .shots()
            .iter()
            .map(|shot| {
                let frame = shot.frame()?;
                let mut row = serde_json::to_value(&frame)?;
                row["entity"] = json!(shot.id.to_bits().to_string());
                row["name"] = json!(shot.name);
                row["clips"] = json!(handles(frame.clips()));
                Ok(row)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Output::Json(json!({
            "document": document, "shots": shots, "clips": handles(views.current_clips()),
        })))
    }
}

pub(super) fn register(ctx: &Context, bus: &Arc<Commands>, host: &Main) -> Result<()> {
    let h = host.clone();
    bus.register(
        ctx,
        "camera_view",
        "查询或设置世界机位、焦距、垂直视角、近裁（米）与曝光。exposure 为对象：mode=manual/physical/auto，字段 ev100、aperture（光圈 f 值）、shutter_seconds、iso、compensation；省略 exposure 保持当前曝光，未写字段取默认值。仅 document 查询；返回的 view（含 exposure）可直接用于无头出图。",
        move |p: View| {
            let h = h.clone();
            async move { h.ask(move |app| p.run(app)).await }
        },
    )?;
    let h = host.clone();
    bus.register(
        ctx,
        "camera_bookmarks",
        "机位：list、remember、recall、remove，编号从 1 开始；每个机位一起保存位姿、镜头、曝光和框名单。set_clips 指定当前镜头的框句柄数组，[] 不使用；follow_scene 跟随场景（返回 clips 为 null）。取回可撤销，并恢复该机位的曝光。",
        move |p: Bookmarks| {
            let h = h.clone();
            async move { h.ask(move |app| p.run(app)).await }
        },
    )
}

#[cfg(test)]
#[path = "../../tests/unit/automation/camera.rs"]
mod tests;
