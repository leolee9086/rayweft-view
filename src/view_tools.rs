//! 查看工具插件。原生相机操作与可选的 F3D 外部进程使用不同的入口。
//! 仅使用显式指定或系统安装的程序，不在模型所在目录搜索可执行文件。
use crate::camera::Orbit;
use anyhow::{Context as _, Result, ensure};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use std::{
    convert::Infallible,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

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
#[derive(Default)]
pub struct ExternalOptions {
    pub grid: bool,
    pub axis: bool,
    pub edges: bool,
    pub orthographic: bool,
    pub metadata: bool,
    pub fps: bool,
    pub ao: bool,
    pub aa: bool,
    pub tone: bool,
}
impl ExternalOptions {
    pub fn flags(&self) -> Vec<&'static str> {
        [
            (self.grid, "--grid"),
            (self.axis, "--axis"),
            (self.edges, "--edges"),
            (self.orthographic, "--camera-orthographic"),
            (self.metadata, "--metadata"),
            (self.fps, "--fps"),
            (self.ao, "--ambient-occlusion"),
            (self.aa, "--anti-aliasing=fxaa"),
            (self.tone, "--tone-mapping"),
        ]
        .into_iter()
        .filter_map(|(on, arg)| on.then_some(arg))
        .collect()
    }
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
    fn executable(&self) -> Result<PathBuf> {
        let exe = if let Some(p) = std::env::var_os("RAYWEFT_F3D") {
            PathBuf::from(p)
        } else {
            PathBuf::from(
                std::env::var_os("ProgramFiles").context("请设置 RAYWEFT_F3D 为绝对路径")?,
            )
            .join("F3D/bin/f3d.exe")
        };
        ensure!(
            exe.is_absolute() && exe.is_file(),
            "找不到 F3D，请安装 4.0.1 或设置 RAYWEFT_F3D 为完整程序路径"
        );
        Ok(exe)
    }
    /// 用户在命令行明确传入的参数逐项透传，包括读入器、脚本与批处理选项。
    pub fn cli(&self, args: impl IntoIterator<Item = OsString>) -> Result<()> {
        let status = Command::new(self.executable()?).args(args).status()?;
        ensure!(status.success(), "F3D 退出：{status}");
        Ok(())
    }
    /// 窗口入口只接受磁盘上的模型和类型化选项，绝不从文件名解析命令行。
    pub fn launch(&self, path: &Path, options: &ExternalOptions) -> Result<()> {
        let model = path.canonicalize()?;
        ensure!(model.is_file(), "请选择模型文件");
        let mut child = Command::new(self.executable()?)
            .args(options.flags())
            .arg(OsStr::new(&model))
            .spawn()?;
        std::thread::spawn(move || match child.wait() {
            Ok(s) if s.success() => {}
            Ok(s) => eprintln!("F3D: {s}"),
            Err(e) => eprintln!("F3D: {e}"),
        });
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standard_views() {
        let mut cam = Orbit::fit(-glam::Vec3::ONE, glam::Vec3::ONE, 1.);
        let d = cam.distance();
        for (_, view) in Direction::ALL {
            ViewTools.orient(&mut cam, view);
            assert!(cam.matrix(1.).is_finite());
            assert!((cam.eye().length() - d).abs() < 1e-4);
        }
        ViewTools.orient(&mut cam, Direction::Top);
        assert!(cam.eye().normalize().dot(glam::Vec3::Y) > 0.999);
    }
    #[test]
    fn flags_are_opt_in() {
        let opt = ExternalOptions {
            grid: true,
            edges: true,
            ..Default::default()
        };
        assert_eq!(opt.flags(), ["--grid", "--edges"]);
    }
}
