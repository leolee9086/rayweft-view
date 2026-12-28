//! CLI 只把拼写转为数值。无头 MCP、光追与快速预览在这里选机位、应用覆盖。
use anyhow::{Context as _, Result, ensure};
use glam::Vec3;
use rayweft_view::camera::{Exposure, Orbit, Views};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
pub(crate) struct CameraOptions {
    /// 从 1 开始的文档书签。省略时使用开场相机，旧场景自动取景。
    pub shot: Option<usize>,
    /// 世界位置（米），指定时还须给出 target 或 orientation + orbit_distance。
    pub eye: Option<[f32; 3]>,
    pub target: Option<[f32; 3]>,
    /// 相机局部到世界的单位四元数 xyzw，局部 -Z 朝前、+Y 朝上。
    pub orientation: Option<[f32; 4]>,
    pub orbit_distance: Option<f32>,
    /// 垂直视角（5–120 度），不与 focal_mm 同用。
    pub vertical_fov: Option<f32>,
    /// 焦距（毫米），按 24 mm 片高换算。
    pub focal_mm: Option<f32>,
    /// 近裁平面沿光轴的距离（米），仅作用于主射线。省略时继承机位。
    pub near_clip: Option<f32>,
    /// 曝光设置（mode、ev100、aperture、shutter_seconds、iso、compensation）。
    /// 省略时继承所选机位的曝光；给出时整体替换，未写字段按手动 EV0 的默认值补齐。
    pub exposure: Option<Exposure>,
}

impl CameraOptions {
    pub fn resolve(&self, views: &Views, min: Vec3, max: Vec3, aspect: f32) -> Result<Orbit> {
        let fit = Orbit::fit(min, max, aspect);
        let mut camera = views.initial(fit, self.shot)?.with_lens(
            self.vertical_fov,
            self.focal_mm,
            self.near_clip,
        )?;
        // 仅无文档相机、也未指定世界位置时，视角变化才随模型重新取景。
        if self.vertical_fov.or(self.focal_mm).is_some()
            && self.shot.is_none()
            && views.active().is_none()
            && self.eye.is_none()
        {
            camera = camera.refit(min, max, aspect);
        }
        let camera =
            camera.with_world_view(self.eye, self.target, self.orientation, self.orbit_distance)?;
        match self.exposure {
            Some(exposure) => camera.with_exposure(exposure),
            None => Ok(camera),
        }
    }

    pub fn record(&self, camera: Orbit, record: &mut Value) {
        record["exposure"] = json!(camera.exposure());
        record["shot"] = json!(self.shot);
        record["near_clip"] = json!(camera.near_clip());
        record["vertical_fov"] = json!(camera.vertical_fov());
        record["focal_mm"] = json!(camera.focal_mm());
        record["eye"] = json!(camera.eye().to_array());
        record["orientation"] = json!(camera.rotation().to_array());
        record["orbit_distance"] = json!(camera.distance());
        record["target"] = json!(self.target.unwrap_or_else(|| {
            (camera.eye() - camera.rotation() * Vec3::Z * camera.distance()).to_array()
        }));
    }
}

/// 两种 CLI 都能原样粘贴视口复制的命令。禁止非有限浮点被 JSON 转成 null 后悄悄继承。
pub(crate) fn camera_arg(
    key: &str,
    mut take: impl FnMut() -> Result<String>,
) -> Result<Option<Value>> {
    let mut number = || -> Result<f32> {
        let x = take()?.parse::<f32>()?;
        ensure!(x.is_finite(), "{key} 必须是有限数");
        Ok(x)
    };
    Ok(Some(match key {
        "eye" | "target" => json!([number()?, number()?, number()?]),
        "orientation" => json!([number()?, number()?, number()?, number()?]),
        "orbit_distance" | "near_clip" | "vertical_fov" | "focal_mm" => json!(number()?),
        "shot" | "width" | "height" => json!(take()?.parse::<u32>()?),
        // 曝光与 camera_view / --views 共用同一个 JSON 对象，避免平铺字段与
        // 无头诊断的 aperture（天球采样窗口）等已有参数重名。
        "exposure" => {
            let raw = take()?;
            // frame_args 写成 --exposure '<紧凑JSON>'。按空白拆词时引号仍在；
            // PowerShell 等已剥去引号时原样解析。只有首尾引号成对才剥离。
            let raw = ['\'', '"']
                .into_iter()
                .find_map(|quote| raw.strip_prefix(quote).and_then(|v| v.strip_suffix(quote)))
                .unwrap_or(&raw);
            // serde 也可按位置从数组解码结构体；命令只接受具名字段。
            ensure!(
                raw.trim_start().starts_with('{'),
                "{key} 需要曝光 JSON 对象"
            );
            let exposure: Exposure = serde_json::from_str(raw).with_context(|| {
                format!("{key} 需要曝光 JSON 对象，例如 {{\"mode\":\"auto\",\"compensation\":0.5}}")
            })?;
            // 在解析阶段就校验全部字段，避免非有限值经 JSON 变成 null 后悄悄回退默认值。
            json!(exposure.validate()?)
        }
        _ => return Ok(None),
    }))
}
