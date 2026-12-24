//! 离线文档入口只做参数适配；与窗口共用导入器、相机、ECS 提取和标准发布器。
use anyhow::{Context as _, Result, ensure};
use cordis::Context;
use cordis_commands::{Commands, Output, Source};
use rayweft_view::{
    camera::{Orbit, Views},
    import::Importers,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Semaphore;

mod pat;
mod section;
pub(crate) use pat::read_pat;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Pose {
    eye: [f32; 3],
    target: Option<[f32; 3]>,
    orientation: Option<[f32; 4]>,
    orbit_distance: Option<f32>,
    vertical_fov: f32,
    /// 光轴方向的近裁距离（米），兼容不含此字段的原有机位。
    near_clip: Option<f32>,
    aspect_ratio: f32,
}

impl Pose {
    fn camera(&self, base: Orbit) -> Result<Orbit> {
        base.with_lens(Some(self.vertical_fov), None, self.near_clip)?
            .with_world_view(
                Some(self.eye),
                self.target,
                self.orientation,
                self.orbit_distance,
            )
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Opening {
    Number(usize),
    Pose(Pose),
}

/// 这是一次操作的相机参数，不是场景文件。可直接使用 inspect 返回的 views。
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ViewSet {
    shots: Vec<Pose>,
    /// 开场镜头，填从 1 开始的书签号或独立世界机位。
    active: Option<Opening>,
}

impl ViewSet {
    fn build(self, base: Orbit) -> Result<Views> {
        let mut views = Views::default();
        for (i, pose) in self.shots.iter().enumerate() {
            pose.camera(base)
                .and_then(|cam| views.remember(cam, pose.aspect_ratio))
                .with_context(|| format!("机位 {}", i + 1))?;
        }
        match self.active {
            None => {}
            Some(Opening::Number(number)) => {
                let frame = views.shot(number)?;
                views.set_active(frame.restore(base)?, frame.aspect_ratio)?;
            }
            Some(Opening::Pose(pose)) => views.set_active(pose.camera(base)?, pose.aspect_ratio)?,
        }
        Ok(views)
    }
}

struct Destination {
    path: PathBuf,
    views: Option<ViewSet>,
    material_row: Option<usize>,
}

fn run(importer: &Importers, input: &Path, save: Option<Destination>) -> Result<Value> {
    if let Some(dst) = &save {
        ensure!(!dst.path.try_exists()?, "目标已存在，请使用新文件名");
        ensure!(
            dst.views.is_none() || dst.material_row.is_none(),
            "单材质不能带机位"
        );
    }
    let mut doc = importer.open(input)?;
    let raster = doc.extract()?;
    let (min, max, triangles) = (raster.min, raster.max, raster.triangles);
    drop(raster);
    let (path, only) = if let Some(dst) = save {
        if let Some(v) = dst.views {
            // 显式世界机位只继承导航尺度，画幅由每个机位独立指定。
            *doc.views_mut() = v.build(Orbit::fit(min, max, 1.))?;
        }
        (Some(dst.path), dst.material_row)
    } else {
        (None, None)
    };
    let sections = path.is_none().then(|| section::catalog(&mut doc));
    let snapshot = doc.export_snapshot(only)?;
    drop(doc);
    let mut report = snapshot.summary();
    if let Some(sections) = sections {
        report["sections"] = sections;
    }
    if only.is_none() {
        report["triangles"] = json!(triangles);
        report["bounds"] = json!([min.to_array(), max.to_array()]);
    }
    if let Some(path) = path {
        snapshot.save(&path)?;
        report["path"] = json!(path);
    }
    Ok(report)
}

pub fn cli(
    importer: &Importers,
    mode: &str,
    mut args: impl Iterator<Item = OsString>,
) -> Result<()> {
    let input = PathBuf::from(args.next().context("需要输入模型")?).canonicalize()?;
    if matches!(mode, "--export-section" | "--save-section") {
        println!(
            "{}",
            section::cli(importer, &input, args, mode == "--save-section")?
        );
        return Ok(());
    }
    let save = if mode == "--save-model" {
        // 相对的单文件名也要有可用的父目录，供标准发布器暂存。
        let path = std::path::absolute(PathBuf::from(args.next().context("需要新输出文件")?))?;
        let mut dst = Destination {
            path,
            views: None,
            material_row: None,
        };
        if let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--views") => {
                    let s = std::fs::read_to_string(args.next().context("需要机位 JSON 路径")?)?;
                    dst.views = Some(serde_json::from_str(s.trim_start_matches('\u{feff}'))?);
                }
                Some("--material-row") => {
                    let row = args.next().context("需要从 0 开始的材质行号")?;
                    dst.material_row = Some(row.to_string_lossy().parse()?);
                }
                _ => anyhow::bail!("请指定 --views 或 --material-row"),
            }
        }
        Some(dst)
    } else {
        None
    };
    ensure!(args.next().is_none(), "多余的文档参数");
    println!("{}", run(importer, &input, save)?);
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Inspect {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Save {
    /// 仅文件名，不含目录，写入启动时指定的输出根目录。
    name: String,
    /// 指定时替换本次导出的全部机位。不修改源文件。
    views: Option<ViewSet>,
    /// 仅保存单个 MaterialX 时使用，从 0 开始。
    material_row: Option<usize>,
}

fn output_path(root: &Path, value: &str) -> Result<PathBuf> {
    let name = Path::new(value);
    ensure!(
        name.file_name() == Some(name.as_os_str()) && !value.contains(['/', '\\', ':']),
        "只能指定输出目录内的新文件名"
    );
    Ok(root.join(name))
}

impl Save {
    fn destination(self, root: &Path) -> Result<Destination> {
        Ok(Destination {
            path: output_path(root, &self.name)?,
            views: self.views,
            material_row: self.material_row,
        })
    }
}

/// 只读启动时授权的源。在阻塞线程中串行导入；不占用渲染设备或重用上一个任务的文档。
#[derive(Clone)]
struct Session {
    importer: Arc<Importers>,
    input: PathBuf,
    root: PathBuf,
    gate: Arc<Semaphore>,
}

impl Session {
    async fn execute(
        self,
        task: impl FnOnce(&Importers, &Path, &Path) -> Result<Value> + Send + 'static,
    ) -> Result<Output> {
        let permit = self
            .gate
            .try_acquire_owned()
            .context("已有文档或渲染任务")?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            task(&self.importer, &self.input, &self.root).map(Output::Json)
        })
        .await?
    }
}

pub fn register(
    ctx: &Context,
    bus: &Arc<Commands>,
    importer: &Arc<Importers>,
    input: &Path,
    root: &Path,
    gate: &Arc<Semaphore>,
) -> Result<()> {
    let session = Session {
        importer: importer.clone(),
        input: input.into(),
        root: root.into(),
        gate: gate.clone(),
    };
    let inspect = session.clone();
    bus.register(
        ctx,
        "model_inspect",
        "读取几何、材质、机位及各机位生效的独立框与可用截面，不创建设备。",
        &[Source::Automation],
        move |_: Inspect| {
            inspect
                .clone()
                .execute(|importer, input, _| run(importer, input, None))
        },
    )?;
    let diagram = session.clone();
    bus.register(
        ctx,
        "model_section_svg",
        "从生效框面导出带文档图案的 SVG。可只高亮一个实区，或用内联 PAT 或图片临时替代文档图案。保孔，开放线用虚线，不封口；只写启动输出目录中的新文件。",
        &[Source::Automation],
        move |s:section::Request| diagram.clone().execute(move |importer,input,root|s.export(importer,input,root)),
    )?;
    let drawings = session.clone();
    bus.register(
        ctx,
        "model_section_save",
        "在指定截面放置或替换一个区域的 PAT 或内联图片，或清除该区域图案。保留其他区域，另存到启动目录的新 USD 文件。",
        &[Source::Automation],
        move |s:section::Save| drawings.clone().execute(move |importer,input,root|s.save(importer,input,root)),
    )?;
    bus.register(
        ctx,
        "model_save",
        "从源模型导出新 USD 或单材质 MTLX；仅写入启动目录，完成才回执。",
        &[Source::Automation],
        move |s: Save| {
            session.clone().execute(move |importer, input, root| {
                run(importer, input, Some(s.destination(root)?))
            })
        },
    )
}
