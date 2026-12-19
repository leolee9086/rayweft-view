//! Shared vertical FOV and world-space camera pose for raster and RT.
use glam::{Mat4, Quat, Vec3};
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
}
impl Orbit {
    pub const FOV: f32 = 45.;
    pub fn fit(min: Vec3, max: Vec3, aspect: f32) -> Self {
        Self::fit_lens(min, max, aspect, Self::FOV)
    }
    pub fn refit(self, min: Vec3, max: Vec3, aspect: f32) -> Self {
        Self::fit_lens(min, max, aspect, self.vertical_fov)
    }
    fn fit_lens(min: Vec3, max: Vec3, aspect: f32, vertical_fov: f32) -> Self {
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
            (5.0..=120.0).contains(&degrees),
            "垂直视角必须在5°至120°之间"
        );
        self.vertical_fov = degrees;
        Ok(self)
    }
    /// 按全画幅 24mm 片高换算。横向视野随实际输出宽高比变化。
    pub fn focal_mm(self) -> f32 {
        12. / (self.vertical_fov.to_radians() * 0.5).tan()
    }
    pub fn with_focal_mm(self, mm: f32) -> anyhow::Result<Self> {
        self.with_vertical_fov(2. * (12. / mm).atan().to_degrees())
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
        if let Some((_, q)) = self.pose {
            let [a, b, c, d] = q.to_array();
            return format!(
                "--eye {x} {y} {z} --orientation {a} {b} {c} {d} --orbit-distance {} --vertical-fov {} --width {width} --height {height}",
                self.distance, self.vertical_fov
            );
        }
        let [tx, ty, tz] = self.target.to_array();
        format!(
            "--eye {x} {y} {z} --target {tx} {ty} {tz} --vertical-fov {} --width {width} --height {height}",
            self.vertical_fov
        )
    }
    pub fn planes(&self) -> (f32, f32) {
        (
            (self.distance - self.radius * 1.5).max(self.radius * 0.0001),
            self.distance + self.radius * 4.,
        )
    }
    pub fn matrix(&self, aspect: f32) -> Mat4 {
        let (near, far) = self.planes();
        Mat4::perspective_rh(self.vertical_fov.to_radians(), aspect, near, far)
            * Mat4::from_rotation_translation(self.rotation(), self.eye()).inverse()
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
