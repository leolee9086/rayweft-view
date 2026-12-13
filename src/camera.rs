//! Shared vertical FOV and world-space camera pose for raster and RT.
use glam::{Mat4, Quat, Vec3};
#[derive(Clone, Copy, PartialEq)]
pub struct Orbit {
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
            pitch: -0.25,
            vertical_fov,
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
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }
    pub fn distance(&self) -> f32 {
        self.distance
    }
    pub fn eye(&self) -> Vec3 {
        self.target + self.rotation() * Vec3::Z * self.distance
    }
    /// 世界空间机位参数，可直接粘贴到随包脚本的命令末尾。只描述镜头，不隐式复制资产和环境。
    pub fn frame_args(&self, [width, height]: [u32; 2]) -> String {
        let [x, y, z] = self.eye().to_array();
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
        self.yaw -= dx * 0.006;
        self.pitch = (self.pitch - dy * 0.006).clamp(-1.56, 1.56);
    }
    pub fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let scale =
            2. * self.distance * (self.vertical_fov.to_radians() * 0.5).tan() / height.max(1.);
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
    fn frame_args_roundtrip_after_navigation() {
        let mut cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
        cam.rotate(13., -47.);
        cam.pan(8., 2., 600.);
        cam.zoom(3.);
        let args = cam.frame_args([901, 600]);
        let words: Vec<_> = args.split_whitespace().collect();
        let point =
            |i: usize| Vec3::from_array(std::array::from_fn(|j| words[i + j].parse().unwrap()));
        let restored = cam.look_at(point(1), point(5)).unwrap();
        assert!(cam.eye().distance(restored.eye()) < 1e-5);
        assert_eq!(cam.target, restored.target);
        assert!(args.ends_with("--width 901 --height 600"));
    }
    #[test]
    fn lens_changes_projection_not_pose() {
        let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.5);
        for mm in [12., 24., 35., 50., 85., 200.] {
            let lens = cam.with_focal_mm(mm).unwrap();
            assert_eq!(cam.eye(), lens.eye());
            assert_eq!(cam.rotation(), lens.rotation());
            assert!((lens.focal_mm() - mm).abs() < 0.0001);
            // matrix 为投影视图积，先将相机局部的上方向转到世界空间。
            let up = lens.rotation() * Vec3::Y;
            assert!(((lens.matrix(1.5) * up.extend(0.)).y - mm / 12.).abs() < 0.0001);
            assert_eq!(
                lens.refit(-Vec3::ONE, Vec3::ONE, 1.5).vertical_fov(),
                lens.vertical_fov()
            );
        }
        assert!(cam.with_vertical_fov(f32::NAN).is_err());
        assert!(cam.with_focal_mm(0.).is_err());
    }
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
