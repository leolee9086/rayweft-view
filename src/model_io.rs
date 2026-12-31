//! 离线文档入口只做参数适配；与窗口共用导入器、相机、ECS 提取和标准发布器。
use anyhow::{Context as _, Result, ensure};
use cordis::Context;
use cordis_commands::{Commands, Output};
use rayweft_view::{
    archive::SelectionOrigin,
    camera::{Exposure, Orbit, ViewSnapshot},
    environment::Lighting,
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
mod selection;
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
    /// 曝光设置；旧机位 JSON 没有该字段时沿用手动 EV0。
    #[serde(default)]
    exposure: Exposure,
    aspect_ratio: f32,
}

impl Pose {
    fn camera(&self, base: Orbit) -> Result<Orbit> {
        base.with_lens(Some(self.vertical_fov), None, self.near_clip)?
            .with_exposure(self.exposure)?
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
    fn build(self, base: Orbit) -> Result<ViewSnapshot> {
        let mut views = ViewSnapshot::default();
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
    node_rows: Option<Vec<usize>>,
    views: Option<ViewSet>,
    material_row: Option<usize>,
    origin: Option<SelectionOrigin>,
}

impl Destination {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.origin.is_none() || self.node_rows.is_some(),
            "origin 仅用于选区另存，请同时指定选区（node_rows 或 --nodes）"
        );
        Ok(())
    }
}

enum Operation {
    Inspect(Inspect),
    Save(Destination),
}

/// 一次离线操作的输入。进入文件队列前冻结已选天球，绝不在后台读可能已换图的会话。
struct Input<'a> {
    importer: &'a Importers,
    path: &'a Path,
    sky: Option<Lighting>,
}
impl Input<'_> {
    fn open(self) -> Result<rayweft_view::scene::Document> {
        let mut doc = self.importer.open(self.path)?;
        if let Some(sky) = self.sky {
            doc.world.insert_resource(sky);
        }
        Ok(doc)
    }
}

fn run(input: Input<'_>, operation: Operation) -> Result<Value> {
    let save = match operation {
        Operation::Inspect(query) => {
            ensure!(
                query.node_offset.is_none() || query.material_offset.is_none(),
                "请分别查询节点和材质"
            );
            if let Some(offset) = query.node_offset {
                let page = selection::catalog(&mut input.open()?, offset);
                return Ok(json!({"node_page":page}));
            }
            if let Some(offset) = query.material_offset {
                let names = input.open()?.material_names()?;
                let items: Vec<_> = names
                    .iter()
                    .enumerate()
                    .skip(offset)
                    .take(128)
                    .map(|(row, name)| json!({"row":row, "name":name}))
                    .collect();
                return Ok(
                    json!({"material_page":{"offset":offset,"total":names.len(),"items":items}}),
                );
            }
            None
        }
        Operation::Save(dst) => {
            dst.validate()?;
            let target = rayweft_output::Target::new_file(dst.path)?;
            if let Some(rows) = &dst.node_rows {
                ensure!(!rows.is_empty(), "需要指定至少一个节点行号");
                ensure!(
                    dst.views.is_none() && dst.material_row.is_none(),
                    "选区不能带机位或单独指定材质"
                );
                return selection::save(
                    input.open()?,
                    selection::Target::Nodes(rows),
                    dst.origin.unwrap_or_default(),
                    &target,
                );
            }
            if let Some(row) = dst.material_row {
                ensure!(dst.views.is_none(), "单材质不能带机位");
                return selection::save(
                    input.open()?,
                    selection::Target::Material(row),
                    SelectionOrigin::World,
                    &target,
                );
            }
            Some((target, dst.views))
        }
    };
    let mut doc = input.open()?;
    let raster = doc.extract()?;
    let (min, max, triangles) = (raster.min, raster.max, raster.triangles);
    drop(raster);
    let target = if let Some((target, views)) = save {
        if let Some(v) = views {
            // 显式世界机位只继承导航尺度，画幅由每个机位独立指定。
            doc.replace_views_for_export(v.build(Orbit::fit(min, max, 1.))?)?;
        }
        Some(target)
    } else {
        None
    };
    let sections = target.is_none().then(|| section::catalog(&mut doc));
    let snapshot = doc.export_snapshot(None)?;
    drop(doc);
    let mut report = snapshot.summary();
    if let Some(sections) = sections {
        report["sections"] = sections;
    }
    report["triangles"] = json!(triangles);
    report["bounds"] = json!([min.to_array(), max.to_array()]);
    if let Some(target) = target {
        snapshot.publish(&target)?;
        report["path"] = json!(target.path());
    }
    Ok(report)
}

/// 命令行摆放原点：三种模式名或 `x,y,z` 世界挂点（米）。
fn parse_origin(value: &str) -> Result<SelectionOrigin> {
    match value.trim() {
        "world" => Ok(SelectionOrigin::World),
        "bottom-center" => Ok(SelectionOrigin::BottomCenter),
        "top-center" => Ok(SelectionOrigin::TopCenter),
        other => {
            let parts: Vec<_> = other.split(',').map(str::trim).collect();
            ensure!(
                parts.len() == 3,
                "origin 应为 world、bottom-center、top-center 或 x,y,z 三个米制坐标"
            );
            let mut point = [0f32; 3];
            for (slot, part) in point.iter_mut().zip(parts) {
                *slot = part.parse::<f32>().context("origin 坐标应为数字")?;
                ensure!(slot.is_finite(), "origin 坐标必须为有限数字");
            }
            Ok(SelectionOrigin::Custom { point })
        }
    }
}

pub fn cli(
    importer: &Importers,
    mode: &str,
    sky: Option<Lighting>,
    mut args: impl Iterator<Item = OsString>,
) -> Result<()> {
    if mode == "--asset-plugins" {
        ensure!(args.next().is_none(), "多余参数");
        println!("{}", importer.asset_plugins());
        return Ok(());
    }
    if matches!(mode, "--save-material" | "--inspect-material") {
        let path = PathBuf::from(args.next().context("需要输入材质")?);
        let output = if mode == "--save-material" {
            Some(std::path::absolute(PathBuf::from(
                args.next().context("需要新输出文件")?,
            ))?)
        } else {
            None
        };
        ensure!(args.next().is_none(), "多余的材质参数");
        let recipe = importer.load_material(&path)?;
        rayweft_view::materials::validate(&recipe.settings)?;
        let name = path.file_stem().context("缺少材质名称")?.to_string_lossy();
        let report = json!({"settings":recipe.settings,
            "textures":recipe.maps.each_ref().map(|t|t.as_ref().map(|pixels|pixels.dimensions())),
            "height_map":recipe.height_map.as_ref().map(|pixels|pixels.dimensions()),"path":output});
        if let Some(target) = output {
            let snapshot =
                rayweft_view::archive::Export::single_material(name.into_owned(), recipe);
            snapshot.save(&target)?;
        }
        println!("{report}");
        return Ok(());
    }
    let input = PathBuf::from(args.next().context("需要输入模型")?).canonicalize()?;
    let input = Input {
        importer,
        path: &input,
        sky,
    };
    if matches!(mode, "--export-section" | "--save-section") {
        println!("{}", section::cli(input, args, mode == "--save-section")?);
        return Ok(());
    }
    let operation = if mode == "--save-model" {
        // 相对的单文件名也要有可用的父目录，供标准发布器暂存。
        let path = std::path::absolute(PathBuf::from(args.next().context("需要新输出文件")?))?;
        let mut dst = Destination {
            path,
            views: None,
            material_row: None,
            node_rows: None,
            origin: None,
        };
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--views") => {
                    ensure!(dst.views.is_none(), "只能指定一次 --views");
                    let s = std::fs::read_to_string(args.next().context("需要机位 JSON 路径")?)?;
                    dst.views = Some(serde_json::from_str(s.trim_start_matches('\u{feff}'))?);
                }
                Some("--material-row") => {
                    ensure!(dst.material_row.is_none(), "只能指定一次 --material-row");
                    let row = args.next().context("需要从 0 开始的材质行号")?;
                    dst.material_row = Some(row.to_string_lossy().parse()?);
                }
                Some("--nodes") => {
                    ensure!(dst.node_rows.is_none(), "只能指定一次 --nodes");
                    let rows = args.next().context("需要逗号分隔的节点行号")?;
                    dst.node_rows = Some(
                        rows.to_string_lossy()
                            .split(',')
                            .map(|s| s.trim().parse::<usize>())
                            .collect::<std::result::Result<_, _>>()
                            .context("节点行号应为从 0 开始的整数")?,
                    );
                }
                Some("--origin") => {
                    ensure!(dst.origin.is_none(), "只能指定一次 --origin");
                    let value = args
                        .next()
                        .context("需要 --origin world、bottom-center、top-center 或 x,y,z")?;
                    dst.origin = Some(parse_origin(&value.to_string_lossy())?);
                }
                _ => anyhow::bail!("请指定 --views、--nodes、--material-row 或 --origin"),
            }
        }
        Operation::Save(dst)
    } else {
        let mut query = Inspect::default();
        if let Some(arg) = args.next() {
            let offset = args
                .next()
                .map(|v| v.to_string_lossy().parse())
                .transpose()?
                .unwrap_or(0);
            match arg.to_str() {
                Some("--nodes") => query.node_offset = Some(offset),
                Some("--materials") => query.material_offset = Some(offset),
                _ => anyhow::bail!("请指定 --nodes 或 --materials 和可选的起始行号"),
            }
        }
        Operation::Inspect(query)
    };
    ensure!(args.next().is_none(), "多余的文档参数");
    println!("{}", run(input, operation)?);
    Ok(())
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Inspect {
    /// 指定时只列出节点，从 0 开始，每页最多 128 行。
    node_offset: Option<usize>,
    /// 指定时只列出材质行号和名称，每页最多 128 行。不能与 node_offset 同用。
    material_offset: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Save {
    /// 仅文件名，不含目录，写入启动时指定的输出根目录。
    name: String,
    /// 指定时替换本次导出的全部机位。不修改源文件。
    views: Option<ViewSet>,
    /// 从 model_inspect 的 node_page 选择节点行号，保存各自完整的模型分支。
    node_rows: Option<Vec<usize>>,
    /// 仅选区（node_rows）可用：摆放原点。省略或 world 保留世界坐标；bottom_center、top_center 按选区实际几何包围盒；custom 用 point 指定世界挂点（米）。
    origin: Option<SelectionOrigin>,
    /// 仅保存单个材质时使用，从 0 开始；目标后缀用 .usdz 单文件（含贴图）或 .mtlx。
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
            node_rows: self.node_rows,
            material_row: self.material_row,
            origin: self.origin,
        })
    }
}

/// 只读启动时授权的源。在阻塞线程中串行导入；不占用渲染设备或重用上一个任务的文档。
#[derive(Clone)]
struct Session {
    files: Arc<crate::files::Files>,
    importer: Arc<Importers>,
    input: PathBuf,
    root: PathBuf,
    gate: Arc<Semaphore>,
    environment: Arc<dyn Fn() -> Result<Option<Lighting>> + Send + Sync>,
}

impl Session {
    async fn execute(
        self,
        lane: crate::files::Lane,
        task: impl FnOnce(Input<'_>, &Path) -> Result<Value> + Send + 'static,
    ) -> Result<Output> {
        let permit = self
            .gate
            .try_acquire_owned()
            .context("已有文档或渲染任务")?;
        let sky = (self.environment)()?;
        self.files
            .run(lane, move || {
                let _permit = permit;
                task(
                    Input {
                        importer: &self.importer,
                        path: &self.input,
                        sky,
                    },
                    &self.root,
                )
                .map(Output::Json)
            })
            .await
    }
}

pub fn register(
    ctx: &Context,
    bus: &Arc<Commands>,
    importer: &Arc<Importers>,
    input: &Path,
    root: &Path,
    gate: &Arc<Semaphore>,
    environment: impl Fn() -> Result<Option<Lighting>> + Send + Sync + 'static,
) -> Result<()> {
    let session = Session {
        files: ctx.try_service::<crate::files::Files>()?,
        importer: importer.clone(),
        input: input.into(),
        root: root.into(),
        gate: gate.clone(),
        environment: Arc::new(environment),
    };
    let inspect = session.clone();
    bus.register(
        ctx,
        "model_inspect",
        "读取几何、材质、环境光照、机位及各机位生效的独立框与可用截面；传 node_offset 或 material_offset 时分别列出源模型节点或材质（每页 128 行，从 0 开始）。",
        move |query: Inspect| {
            inspect
                .clone()
                .execute(crate::files::Lane::Model,move |input, _| run(input, Operation::Inspect(query)))
        },
    )?;
    let diagram = session.clone();
    bus.register(
        ctx,
        "model_section_svg",
        "从生效框面导出带文档图案的 SVG。场景材质只导出轮廓。可只高亮一个实区，或用内联 PAT 或图片临时替代文档图案。保孔，开放线用虚线，不封口；只写启动输出目录中的新文件。",
        move |s:section::Request| diagram.clone().execute(crate::files::Lane::ModelOutput,move |input,root|s.export(input,root)),
    )?;
    let drawings = session.clone();
    bus.register(
        ctx,
        "model_section_save",
        "在单个实区放置 PAT、内联图片或清除填充；也可用 material_row 将场景材质赋给单区或整面。另存到启动目录的新 USD 文件。",
        move |s:section::Save| drawings.clone().execute(crate::files::Lane::ModelOutput,move |input,root|s.save(input,root)),
    )?;
    bus.register(
        ctx,
        "model_save",
        "导出整场（含当前 HDR 和环境主灯）、选中模型分支（node_rows）或单个材质（material_row：首选 .usdz 单文件，亦可 .mtlx）；node_rows 可配 origin 选择摆放原点（world、bottom_center、top_center 或 custom+point，世界米）；仅写入启动目录的新文件，完成才回执。",
        move |s: Save| {
            session.clone().execute(crate::files::Lane::ModelOutput,move |input, root| {
                run(input, Operation::Save(s.destination(root)?))
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rayweft_view::camera::ExposureMode;

    fn pose(value: serde_json::Value) -> Result<Pose> {
        Ok(serde_json::from_value(value)?)
    }

    #[test]
    fn view_poses_keep_legacy_exposure_default_and_apply_explicit_exposure() -> Result<()> {
        let base = Orbit::fit(glam::Vec3::splat(-1.), glam::Vec3::splat(1.), 1.);
        // 旧机位 JSON 没有 exposure：保持手动 EV0，与旧档和旧脚本一致。
        let legacy = pose(json!({
            "eye": [0.0, 0.0, 3.0], "target": [0.0, 0.0, 0.0],
            "vertical_fov": 45.0, "aspect_ratio": 1.0
        }))?;
        assert_eq!(legacy.exposure, Exposure::default());
        assert_eq!(legacy.camera(base)?.exposure(), Exposure::default());
        // 自动曝光连同补偿一起写入机位；未写字段按默认补齐。
        let auto = pose(json!({
            "eye": [0.0, 0.0, 3.0], "target": [0.0, 0.0, 0.0],
            "vertical_fov": 45.0, "aspect_ratio": 1.0,
            "exposure": {"mode": "auto", "compensation": 1.5}
        }))?;
        let camera = auto.camera(base)?;
        assert_eq!(camera.exposure().mode, ExposureMode::Auto);
        assert_eq!(camera.exposure().compensation, 1.5);
        // 物理模式按光圈、快门与 ISO 折算 EV100：log2(4² / 0.5 × 100 / 800) = 2。
        let physical = pose(json!({
            "eye": [0.0, 0.0, 3.0], "orientation": [0.0, 0.0, 0.0, 1.0],
            "orbit_distance": 3.0, "vertical_fov": 45.0, "aspect_ratio": 1.0,
            "exposure": {"mode": "physical", "aperture": 4.0, "shutter_seconds": 0.5, "iso": 800.0}
        }))?;
        let camera = physical.camera(base)?;
        assert!((camera.exposure().manual_ev100() - 2.0).abs() < 1e-4);
        // 越界曝光在进入 ViewSnapshot 前就拒绝，不会把无效机位写进文件。
        let bad = pose(json!({
            "eye": [0.0, 0.0, 3.0], "target": [0.0, 0.0, 0.0],
            "vertical_fov": 45.0, "aspect_ratio": 1.0,
            "exposure": {"mode": "manual", "ev100": 100.0}
        }))?;
        assert!(bad.camera(base).is_err());
        Ok(())
    }

    #[test]
    fn save_origin_only_with_selection() -> Result<()> {
        let save: Save = serde_json::from_value(json!({
            "name": "茶盘.usdz", "node_rows": [57],
            "origin": {"mode": "bottom_center"}
        }))?;
        assert_eq!(save.origin, Some(SelectionOrigin::BottomCenter));
        save.destination(Path::new("."))?.validate()?;
        // 整场与单材质不能带原点；旧调用省略 origin 仍保留世界坐标。
        for value in [
            json!({"name": "整场.usdz", "origin": {"mode": "world"}}),
            json!({"name": "材质.usdz", "material_row": 0, "origin": {"mode": "top_center"}}),
        ] {
            let save: Save = serde_json::from_value(value)?;
            let error = save.destination(Path::new("."))?.validate().unwrap_err();
            assert!(error.to_string().contains("origin"), "{error}");
        }
        let legacy: Save = serde_json::from_value(json!({"name": "旧.usdz", "node_rows": [0]}))?;
        assert_eq!(legacy.origin, None);
        // 单元变体也拒绝多余字段，缺 point 的 custom 不成立。
        for value in [
            json!({"name": "x.usdz", "node_rows": [0], "origin": {"mode": "world", "point": [1, 2, 3]}}),
            json!({"name": "x.usdz", "node_rows": [0], "origin": {"mode": "custom"}}),
            json!({"name": "x.usdz", "node_rows": [0], "origin": {"mode": "bottom-center"}}),
        ] {
            assert!(serde_json::from_value::<Save>(value).is_err());
        }
        Ok(())
    }

    #[test]
    fn cli_origin_accepts_modes_and_custom_points() -> Result<()> {
        assert_eq!(parse_origin("world")?, SelectionOrigin::World);
        assert_eq!(
            parse_origin("bottom-center")?,
            SelectionOrigin::BottomCenter
        );
        assert_eq!(parse_origin("top-center")?, SelectionOrigin::TopCenter);
        assert_eq!(
            parse_origin(" 1.5, -2, 0.25 ")?,
            SelectionOrigin::Custom {
                point: [1.5, -2., 0.25]
            }
        );
        for bad in [
            "",
            "bottom_center",
            "1,2",
            "1,2,3,4",
            "1,2,x",
            "1,2,NaN",
            "1,2,inf",
        ] {
            assert!(parse_origin(bad).is_err(), "{bad}");
        }
        Ok(())
    }

    fn triangle_obj(dir: &Path) -> Result<(PathBuf, Importers, usize)> {
        use rayweft_view::import::{Importers, Obj};
        let input = dir.join("茶盘.obj");
        std::fs::write(&input, "v 0 0 0\nv 2 0 0\nv 0 1 0\nf 1 2 3\n")?;
        let mut importer = Importers::default();
        importer.register(Obj)?;
        let mut doc = importer.open(&input)?;
        let page = selection::catalog(&mut doc, 0);
        let row = page["items"]
            .as_array()
            .expect("节点页")
            .iter()
            .find(|item| item["mesh"] == json!(true))
            .expect("网格节点")["row"]
            .as_u64()
            .expect("节点行号") as usize;
        Ok((input, importer, row))
    }

    #[test]
    fn headless_selection_save_applies_origin_and_reports() -> Result<()> {
        use rayweft_view::{archive::Usd, import::ModelFormat};
        let dir = tempfile::tempdir()?;
        let (input, importer, row) = triangle_obj(dir.path())?;
        let mut doc = importer.open(&input)?;
        let original = doc.extract()?;
        let (min, max) = (original.min, original.max);
        drop(doc);
        // 走 model_save 的同一份参数和回执：底面中心落到原点。
        let out = dir.path().join("茶盘-底心.usdz");
        let save: Save = serde_json::from_value(json!({
            "name": "茶盘-底心.usdz", "node_rows": [row],
            "origin": {"mode": "bottom_center"}
        }))?;
        let report = run(
            Input {
                importer: &importer,
                path: &input,
                sky: None,
            },
            Operation::Save(save.destination(dir.path())?),
        )?;
        assert_eq!(report["origin"]["mode"], "bottom_center");
        assert_eq!(report["node_rows"], json!([row]));
        assert_eq!(report["path"], json!(out.as_path()));
        let mut copy = Usd.open(&out)?;
        let raster = copy.extract()?;
        let center = (raster.min + raster.max) * 0.5;
        assert!(
            center.x.abs() < 1e-3 && raster.min.y.abs() < 1e-3 && center.z.abs() < 1e-3,
            "底心未在原点: min={:?} max={:?}",
            raster.min,
            raster.max
        );
        assert!(
            (raster.max - raster.min).abs_diff_eq(max - min, 1e-3),
            "底心导出改变了尺寸"
        );
        // 自定义世界挂点：原几何中心落到原点，尺寸不变。
        let point = (min + max) * 0.5;
        let out = dir.path().join("茶盘-挂点.usdz");
        let save: Save = serde_json::from_value(json!({
            "name": "茶盘-挂点.usdz", "node_rows": [row],
            "origin": {"mode": "custom", "point": [point.x, point.y, point.z]}
        }))?;
        let report = run(
            Input {
                importer: &importer,
                path: &input,
                sky: None,
            },
            Operation::Save(save.destination(dir.path())?),
        )?;
        assert_eq!(report["origin"]["mode"], "custom");
        let mut copy = Usd.open(&out)?;
        let raster = copy.extract()?;
        let center = (raster.min + raster.max) * 0.5;
        assert!(center.length() < 1e-3, "挂点未在原点: center={center:?}");
        assert!(
            (raster.max - raster.min).abs_diff_eq(max - min, 1e-3),
            "挂点导出改变了尺寸"
        );
        Ok(())
    }

    #[test]
    fn cli_save_model_accepts_nodes_and_origin() -> Result<()> {
        use rayweft_view::{archive::Usd, import::ModelFormat};
        let dir = tempfile::tempdir()?;
        let (input, importer, row) = triangle_obj(dir.path())?;
        let out = dir.path().join("茶盘-底心.usdz");
        let args = [
            input.clone().into_os_string(),
            out.clone().into_os_string(),
            "--nodes".into(),
            row.to_string().into(),
            "--origin".into(),
            "bottom-center".into(),
        ];
        cli(&importer, "--save-model", None, args.into_iter())?;
        let mut copy = Usd.open(&out)?;
        let raster = copy.extract()?;
        let center = (raster.min + raster.max) * 0.5;
        assert!(
            center.x.abs() < 1e-3 && raster.min.y.abs() < 1e-3 && center.z.abs() < 1e-3,
            "命令行底心未在原点: min={:?} max={:?}",
            raster.min,
            raster.max
        );
        Ok(())
    }
}
