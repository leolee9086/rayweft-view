//! Shared vertical FOV and world-space camera pose for raster and RT.
use glam::{Mat4, Quat, Vec3};
#[derive(Clone, Copy, PartialEq)]
pub struct Orbit {
    target: Vec3,
    radius: f32,
    distance: f32,
    yaw: f32,
    pitch: f32,
}
impl Orbit {
    pub const FOV: f32 = 45.;
    pub fn fit(min: Vec3, max: Vec3, aspect: f32) -> Self {
        let radius = (max - min).length() * 0.5;
        // 以窄边的半视场角包住整个球体，竖屏也能容纳模型。
        let half_angle = ((Self::FOV.to_radians() * 0.5).tan() * aspect.min(1.)).atan();
        Self {
            target: min + (max - min) * 0.5,
            radius,
            distance: radius * 1.06 / half_angle.sin(),
            yaw: 0.45,
            pitch: -0.25,
        }
    }
    pub(crate) fn orient(&mut self, yaw: f32, pitch: f32) {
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
        self.distance = distance;
        self.yaw = back.x.atan2(back.z);
        self.pitch = (-back.y).atan2(back.x.hypot(back.z));
        Ok(self)
    }
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }
    pub fn distance(&self) -> f32 {
        self.distance
    }
    pub fn eye(&self) -> Vec3 {
        self.target + self.rotation() * Vec3::Z * self.distance
    }
    pub fn planes(&self) -> (f32, f32) {
        (
            (self.distance - self.radius * 1.5).max(self.radius * 0.0001),
            self.distance + self.radius * 4.,
        )
    }
    pub fn matrix(&self, aspect: f32) -> Mat4 {
        let (near, far) = self.planes();
        Mat4::perspective_rh(Self::FOV.to_radians(), aspect, near, far)
            * Mat4::from_rotation_translation(self.rotation(), self.eye()).inverse()
    }
    pub fn rotate(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.006;
        self.pitch = (self.pitch - dy * 0.006).clamp(-1.56, 1.56);
    }
    pub fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let scale = 2. * self.distance * (Self::FOV.to_radians() * 0.5).tan() / height.max(1.);
        self.target += self.rotation() * Vec3::new(-dx, dy, 0.) * scale;
    }
    pub fn zoom(&mut self, lines: f32) {
        self.distance =
            (self.distance * (-lines * 0.12).exp()).clamp(self.radius * 0.001, self.radius * 100.);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_all_corners() {
        for aspect in [0.4, 1., 2.4] {
            let bounds = Vec3::new(3., 2., 5.);
            let camera = Orbit::fit(-bounds, bounds, aspect);
            for i in 0..8 {
                let sign = |bit| if i & bit == 0 { -1. } else { 1. };
                let p = camera
                    .matrix(aspect)
                    .project_point3(bounds * Vec3::new(sign(1), sign(2), sign(4)));
                assert!(p.x.abs() < 1. && p.y.abs() < 1. && (0.0..=1.0).contains(&p.z));
            }
        }
    }
}
