//! 原生视图操作，不启动外部查看器。
use crate::camera::Orbit;
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use std::{convert::Infallible, sync::Arc};
pub struct ViewToolsPlugin;
pub struct ViewTools;
impl Service for ViewTools {
    const NAME: &'static str = "rayweft/view/tools";
}
impl Plugin for ViewToolsPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _publication = ctx.provide(Arc::new(ViewTools))?;
        Ok(())
    }
}
#[derive(Clone, Copy, Debug)]
pub enum Direction {
    Front,
    Back,
    Left,
    Right,
    Top,
    Bottom,
    Iso,
}
impl Direction {
    pub const ALL: [(&'static str, Self); 7] = [
        ("前", Self::Front),
        ("后", Self::Back),
        ("左", Self::Left),
        ("右", Self::Right),
        ("顶", Self::Top),
        ("底", Self::Bottom),
        ("等轴测", Self::Iso),
    ];
}
impl ViewTools {
    pub fn orient(&self, camera: &mut Orbit, view: Direction) {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};
        let (yaw, pitch) = match view {
            Direction::Front => (0., 0.),
            Direction::Back => (PI, 0.),
            Direction::Left => (-FRAC_PI_2, 0.),
            Direction::Right => (FRAC_PI_2, 0.),
            Direction::Top => (0., -FRAC_PI_2),
            Direction::Bottom => (0., FRAC_PI_2),
            Direction::Iso => (FRAC_PI_4, -(1.0_f32 / 3.0_f32.sqrt()).asin()),
        };
        camera.orient(yaw, pitch);
    }
}

#[cfg(test)]
#[path = "../tests/unit/view_tools.rs"]
mod tests;
