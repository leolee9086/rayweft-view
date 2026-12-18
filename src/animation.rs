//! 独立的 Cordis 贡献者。所有编辑器控件由参数说明生成，宿主无需识别这个类型。
use crate::transforms::modifiers::{Modifiers, Parameter, Spec};
use cordis::{Context, Plugin};
use glam::{Mat4, Vec3};
pub struct Oscillation;
impl Plugin for Oscillation {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = std::io::Error;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let service = ctx
            .try_service::<Modifiers>()
            .map_err(std::io::Error::other)?;
        let mut parameters: Vec<_> = ["X 振幅（米）", "Y 振幅（米）", "Z 振幅（米）"]
            .into_iter()
            .enumerate()
            .map(|(i, label)| Parameter {
                label: label.into(),
                default: if i == 0 { 1. } else { 0. },
                min: -100000.,
                max: 100000.,
            })
            .collect();
        parameters.push(Parameter {
            label: "周期（秒）".into(),
            default: 4.,
            min: 0.001,
            max: 86400.,
        });
        service
            .register(
                &ctx,
                Spec {
                    key: "oscillation".into(),
                    label: "往返动画".into(),
                    parameters,
                },
                |local, t, args| {
                    // 振幅以父节点坐标计，保持原始仿射基。先取余，长时间播放仍能精确定位相位。
                    let period = args[3] as f64;
                    let phase = t.rem_euclid(period) / period;
                    let wave = (std::f64::consts::TAU * phase).sin() as f32;
                    Ok(Mat4::from_translation(Vec3::from_slice(args) * wave) * local)
                },
            )
            .map_err(std::io::Error::other)
    }
}
