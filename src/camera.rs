//! Shared vertical FOV and world-space camera pose for raster and RT.
mod clip_set;
mod exposure;
mod views;
use crate::clipping::{ClipVolume, Interval};
pub use clip_set::ClipSet;
pub use exposure::{Exposure, ExposureMode};
use glam::{Mat4, Quat, Vec3};
pub use views::{Bookmark, Frame, Shot, ViewEdit, ViewSnapshot, ViewState, Views};
#[derive(Clone, Copy, PartialEq)]
pub struct Orbit {
    // 传统无滚转导航仍沿用 yaw/pitch；实体机位直接保存四元数，避免极点分解。
    pose: Option<(Vec3, Quat)>,
    target: Vec3,
    radius: f32,
    distance: f32,
    yaw: f32,
    pitch: f32,
    vertical_fov: f32,
    exposure: Exposure,
    clip: ClipVolume,
}
impl Orbit {
    pub const FOV: f32 = 45.;
    /// 世界单位为米。默认只跳过眼前 10 微米，避免把身后的几何投到眼前。
    pub const NEAR: f32 = 1e-5;
    /// 标准相机要写出有限的远端，近端必须严格小于它。渲染仍用反向无限远投影。
    pub const USD_FAR: f32 = 1.0e6;
    pub const FOV_MIN: f32 = 5.;
    pub const FOV_MAX: f32 = 120.;
    pub fn fit(min: Vec3, max: Vec3, aspect: f32) -> Self {
        Self::fit_lens(
            min,
            max,
            aspect,
            Self::FOV,
            ClipVolume::behind(Self::NEAR),
            Exposure::default(),
        )
    }
    pub fn refit(self, min: Vec3, max: Vec3, aspect: f32) -> Self {
        Self::fit_lens(
            min,
            max,
            aspect,
            self.vertical_fov,
            self.clip,
            self.exposure,
        )
    }
    fn fit_lens(
        min: Vec3,
        max: Vec3,
        aspect: f32,
        vertical_fov: f32,
        clip: ClipVolume,
        exposure: Exposure,
    ) -> Self {
        let radius = (max - min).length() * 0.5;
        // 以窄边的半视场角包住整个球体，竖屏也能容纳模型。
        let half_angle = ((vertical_fov.to_radians() * 0.5).tan() * aspect.min(1.)).atan();
        Self {
            target: min + (max - min) * 0.5,
            radius,
            distance: radius * 1.06 / half_angle.sin(),
            yaw: 0.45,
            pose: None,
            pitch: -0.25,
            vertical_fov,
            exposure,
            clip,
        }
    }
    pub(crate) fn orient(&mut self, yaw: f32, pitch: f32) {
        self.pose = None;
        self.yaw = yaw;
        self.pitch = pitch;
    }
    /// 绝对世界机位。与视口共享 Y 向上、局部 -Z 朝前的无滚转约定。
    pub fn look_at(mut self, eye: Vec3, target: Vec3) -> anyhow::Result<Self> {
        let back = eye - target;
        let distance = back.length();
        anyhow::ensure!(
            eye.is_finite() && target.is_finite() && distance.is_finite() && distance > 1e-5,
            "无效机位"
        );
        self.target = target;
        self.pose = None;
        self.distance = distance;
        self.yaw = back.x.atan2(back.z);
        self.pitch = (-back.y).atan2(back.x.hypot(back.z));
        Ok(self)
    }
    pub fn vertical_fov(self) -> f32 {
        self.vertical_fov
    }
    pub fn with_vertical_fov(mut self, degrees: f32) -> anyhow::Result<Self> {
        anyhow::ensure!(
            (Self::FOV_MIN..=Self::FOV_MAX).contains(&degrees),
            "垂直视角必须在5°至120°之间"
        );
        self.vertical_fov = degrees;
        Ok(self)
    }
    /// 机位附带的曝光设置。旧机位和新建机位默认是手动 EV0。
    pub fn exposure(self) -> Exposure {
        self.exposure
    }
    /// 替换曝光设置；只改变曝光，不动位姿、焦距与近裁。
    pub fn with_exposure(mut self, exposure: Exposure) -> anyhow::Result<Self> {
        self.exposure = exposure.validate()?;
        Ok(self)
    }
    /// 机位附带的局部框；当前快捷入口只设置 -Z 方向单面。
    pub fn clip(self) -> ClipVolume {
        self.clip
    }
    fn with_clip(mut self, clip: ClipVolume) -> Self {
        self.clip = clip;
        self
    }
    pub fn near_clip(self) -> f32 {
        self.clip.projection_near().expect("机位预设只接受投影近面")
    }
    pub fn with_near_clip(mut self, meters: f32) -> anyhow::Result<Self> {
        anyhow::ensure!(
            (Self::NEAR..Self::USD_FAR).contains(&meters),
            "近裁距离必须 ≥ {} 米且 < {} 米",
            Self::NEAR,
            Self::USD_FAR
        );
        self.clip = ClipVolume::behind(meters);
        Ok(self)
    }
    /// 从眼点到近裁平面的射线参数。不要平移眼点，否则偏远坐标丢精度，命中距离也变了。
    pub fn ray_min(self, direction: Vec3) -> Option<f32> {
        let local = self.rotation().conjugate() * direction;
        Some(
            self.clip
                .interval(Vec3::ZERO, local, Interval::FORWARD)?
                .start,
        )
    }
    /// 所有入口都在当前取景上叠加明确给出的镜头参数；缺省不改变已有值。
    pub fn with_lens(
        self,
        fov: Option<f32>,
        mm: Option<f32>,
        near: Option<f32>,
    ) -> anyhow::Result<Self> {
        let camera = match (fov, mm) {
            (None, None) => self,
            (Some(degrees), None) => self.with_vertical_fov(degrees)?,
            (None, Some(mm)) => self.with_focal_mm(mm)?,
            _ => anyhow::bail!("请只指定 vertical_fov 或 focal_mm"),
        };
        near.map_or(Ok(camera), |meters| camera.with_near_clip(meters))
    }
    /// 按全画幅 24mm 片高换算。横向视野随实际输出宽高比变化。
    pub fn focal_mm(self) -> f32 {
        Self::mm_for(self.vertical_fov)
    }
    fn mm_for(fov: f32) -> f32 {
        12. / (fov.to_radians() * 0.5).tan()
    }
    pub fn focal_range() -> std::ops::RangeInclusive<f32> {
        Self::mm_for(Self::FOV_MAX)..=Self::mm_for(Self::FOV_MIN)
    }
    pub fn with_focal_mm(self, mm: f32) -> anyhow::Result<Self> {
        let range = Self::focal_range();
        anyhow::ensure!(
            range.contains(&mm),
            "焦距必须在 {} 至 {} mm 之间",
            range.start(),
            range.end()
        );
        // 严格校验毫米值后，只消除逆换算在上下限可能产生的末位舍入误差。
        let fov = 2. * (12. / mm).atan().to_degrees();
        self.with_vertical_fov(fov.clamp(Self::FOV_MIN, Self::FOV_MAX))
    }
    /// 视口命令与无头出图接受相同的两种世界机位；未指定时沿用当前取景。
    pub fn with_world_view(
        self,
        eye: Option<[f32; 3]>,
        target: Option<[f32; 3]>,
        orientation: Option<[f32; 4]>,
        orbit_distance: Option<f32>,
    ) -> anyhow::Result<Self> {
        match (eye, target, orientation, orbit_distance) {
            (None, None, None, None) => Ok(self),
            (Some(eye), Some(target), None, None) => self.look_at(eye.into(), target.into()),
            (Some(eye), None, Some(q), Some(distance)) => {
                self.with_pose(eye.into(), Quat::from_array(q), distance)
            }
            _ => anyhow::bail!("指定 eye + target 或 eye + orientation + orbit_distance"),
        }
    }
    /// 从刚性世界位姿恢复镜头，保留绕光轴的滚转及轨道中心距离。
    pub fn with_pose(
        mut self,
        eye: Vec3,
        orientation: Quat,
        distance: f32,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            eye.is_finite()
                && orientation.is_finite()
                && (orientation.length_squared() - 1.).abs() < 1e-3
                && distance.is_finite()
                && distance > 1e-5,
            "无效相机位姿或轨道距离"
        );
        let q = orientation.normalize();
        self.distance = distance;
        self.target = eye - q * Vec3::Z * distance;
        anyhow::ensure!(self.target.is_finite(), "相机目标点溢出");
        self.pose = Some((eye, q));
        Ok(self)
    }
    pub fn world_matrix(&self) -> Mat4 {
        Mat4::from_rotation_translation(self.rotation(), self.eye())
    }
    fn update_pose_eye(&mut self) {
        if let Some((eye, q)) = &mut self.pose {
            *eye = self.target + *q * Vec3::Z * self.distance;
        }
    }
    pub fn rotation(&self) -> Quat {
        if let Some((_, q)) = self.pose {
            return q;
        }
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }
    pub fn distance(&self) -> f32 {
        self.distance
    }
    pub fn eye(&self) -> Vec3 {
        if let Some((p, _)) = self.pose {
            return p;
        }
        self.target + self.rotation() * Vec3::Z * self.distance
    }
    /// 世界空间机位参数，可直接粘贴到随包脚本的命令末尾。只描述镜头，不隐式复制资产和环境。
    pub fn frame_args(&self, [width, height]: [u32; 2]) -> String {
        let [x, y, z] = self.eye().to_array();
        let exposure = self.exposure_arg();
        if let Some((_, q)) = self.pose {
            let [a, b, c, d] = q.to_array();
            return format!(
                "--eye {x} {y} {z} --orientation {a} {b} {c} {d} --orbit-distance {} --vertical-fov {} --near-clip {} --width {width} --height {height}{exposure}",
                self.distance,
                self.vertical_fov,
                self.near_clip()
            );
        }
        let [tx, ty, tz] = self.target.to_array();
        format!(
            "--eye {x} {y} {z} --target {tx} {ty} {tz} --vertical-fov {} --near-clip {} --width {width} --height {height}{exposure}",
            self.vertical_fov,
            self.near_clip()
        )
    }

    /// 非默认曝光随复制的命令一起带上。紧凑 JSON 用单引号包住，PowerShell 可直接粘贴。
    fn exposure_arg(&self) -> String {
        if self.exposure == Exposure::default() {
            return String::new();
        }
        match serde_json::to_string(&self.exposure) {
            Ok(json) => format!(" --exposure '{json}'"),
            Err(_) => String::new(),
        }
    }

    pub fn projection(&self, aspect: f32) -> Mat4 {
        Mat4::perspective_infinite_reverse_rh(
            self.vertical_fov.to_radians(),
            aspect,
            self.near_clip(),
        )
    }
    pub fn matrix(&self, aspect: f32) -> Mat4 {
        self.projection(aspect) * self.world_matrix().inverse()
    }
    pub fn rotate(&mut self, dx: f32, dy: f32) {
        if let Some((_, q)) = &mut self.pose {
            *q = (Quat::from_rotation_y(-dx * 0.006) * *q * Quat::from_rotation_x(-dy * 0.006))
                .normalize();
            self.update_pose_eye();
            return;
        }
        self.yaw -= dx * 0.006;
        self.pitch = (self.pitch - dy * 0.006).clamp(-1.56, 1.56);
    }
    pub fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let scale =
            2. * self.distance * (self.vertical_fov.to_radians() * 0.5).tan() / height.max(1.);
        self.target += self.rotation() * Vec3::new(-dx, dy, 0.) * scale;
        self.update_pose_eye();
    }
    pub fn zoom(&mut self, lines: f32) {
        self.distance =
            (self.distance * (-lines * 0.12).exp()).clamp(self.radius * 0.001, self.radius * 100.);
        self.update_pose_eye();
    }
}

#[cfg(test)]
#[path = "../tests/unit/camera.rs"]
mod tests;
