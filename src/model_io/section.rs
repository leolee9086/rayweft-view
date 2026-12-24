//! 无窗口入口。框号按当前机位中启用的独立框编号，与 Visibility 的实体序一致。
use super::{Importers, output_path, read_pat};
use anyhow::{Context, Result, ensure};
use rayweft_view::{
    clipping::{
        section::{Pattern, Point},
        slice::Face,
    },
    scene::Document,
    transforms::clips,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::BufWriter,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
enum Side {
    XMin,
    XMax,
    YMin,
    YMax,
    ZMin,
    ZMax,
}

impl Side {
    const PAIRS: [[Self; 2]; 3] = [
        [Self::XMin, Self::XMax],
        [Self::YMin, Self::YMax],
        [Self::ZMin, Self::ZMax],
    ];

    fn face(self, number: NonZeroUsize) -> Face {
        let (axis, upper) = match self {
            Self::XMin => (0, false),
            Self::XMax => (0, true),
            Self::YMin => (1, false),
            Self::YMax => (1, true),
            Self::ZMin => (2, false),
            Self::ZMax => (2, true),
        };
        Face {
            volume: number.get() - 1,
            axis,
            upper,
        }
    }
}

/// 保持原 views 数据可以直接传给 model_save。框名可能重复，故在独立目录中
/// 给每个选择集列出按生效顺序排列的框；同一框的面表只存一次。
pub(super) fn catalog(doc: &mut Document) -> Value {
    let mut boxes = vec![];
    let mut ids = vec![];
    for (id, label, on) in clips::choices(&mut doc.world) {
        if !on {
            continue;
        }
        let shape = clips::clip(&doc.world, id)
            .expect("框列表仍属于同一世界")
            .shape;
        let (lo, hi) = shape.bounds();
        let mut faces = vec![];
        for (axis, [min, max]) in Side::PAIRS.iter().copied().enumerate() {
            if lo[axis].is_some() {
                faces.push(min);
            }
            if hi[axis].is_some() {
                faces.push(max);
            }
        }
        ids.push(id);
        boxes.push(json!({"name":label.as_ref(),"faces":faces,"lower":lo,"upper":hi}));
    }
    let list = |set: &rayweft_view::camera::ClipSet| {
        ids.iter()
            .enumerate()
            .filter(|(_, id)| set.includes(**id))
            .map(|(i, _)| i + 1)
            .collect::<Vec<_>>()
    };
    let views = doc.views();
    let shots = views
        .shots()
        .iter()
        .map(|f| list(f.clips()))
        .collect::<Vec<_>>();
    json!({"boxes":boxes,"current":list(views.current_clips()),"shots":shots})
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    /// 只能使用启动输出目录内的新 .svg 文件名。
    name: String,
    /// 书签序号，从 1 开始。省略时用文档当前框集合。
    shot: Option<NonZeroUsize>,
    /// 生效框序号，从 1 开始，按 model_inspect 的 sections.current 或对应 shots 列表中的位置。
    #[serde(rename = "box")]
    number: NonZeroUsize,
    /// 框局部坐标的下界或上界。
    face: Side,
    /// 可选的截面填充。只接收 PAT 原文或内联图片，不读取客户端提供的路径。
    hatch: Option<Hatch>,
    /// 仅高亮一个实区，按米制 [u,v] 选点。与临时 hatch 互斥。
    highlight_m: Option<Point>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Save {
    /// 新文件名，限 usd、usda、usdc、usdz。
    name: String,
    /// 书签号，从 1 开始；省略时使用当前机位。
    shot: Option<NonZeroUsize>,
    /// 生效框序号，从 1 开始。
    #[serde(rename = "box")]
    number: NonZeroUsize,
    face: Side,
    /// 放置或替换单个区域，必须给出 hatch.at_m。
    hatch: Option<Hatch>,
    /// 场景材质行号，从 0 开始，与 --materials 一致；与 hatch 和清除互斥。
    material_row: Option<usize>,
    /// 场景材质的实区选点，框面局部米制 [u,v]，与 whole_face 二选一。
    at_m: Option<Point>,
    /// 对该面当前所有封闭实区应用同一个场景材质，跳过孔和开放线。
    #[serde(default)]
    whole_face: bool,
    /// 清除指定位置的图案。
    clear_at_m: Option<Point>,
}

impl Save {
    pub(super) fn save(self, importer: &Importers, input: &Path, root: &Path) -> Result<Value> {
        let path = output_path(root, &self.name)?;
        save(
            importer,
            input,
            &path,
            self.shot,
            self.number,
            self.face,
            Edit::new(
                self.hatch.map(Hatch::prepare).transpose()?,
                self.clear_at_m,
                self.material_row,
                self.at_m,
                self.whole_face,
            )?,
        )
    }
}

enum Edit {
    Region(Point, Option<Pattern>),
    Material { row: usize, at: Option<Point> },
}

impl Edit {
    /// 入口只解释选点语义；打开文档后才把行号换成稳定的材质引用。
    fn new(
        hatch: Option<Placement>,
        clear: Option<Point>,
        row: Option<usize>,
        at: Option<Point>,
        whole: bool,
    ) -> Result<Self> {
        match (hatch, clear, row, at, whole) {
            (Some(h), None, None, None, false) => Ok(Self::Region(
                h.at_m.context("保存填充需要指定区域内部的 at_m 选点")?,
                Some(h.pattern),
            )),
            (None, Some(at), None, None, false) => Ok(Self::Region(at, None)),
            (None, None, Some(row), at, whole) if whole != at.is_some() => {
                Ok(Self::Material { row, at })
            }
            (None, None, Some(_), _, _) => {
                anyhow::bail!("场景材质必须选定一个实区（at_m）或整面（whole_face）")
            }
            _ => anyhow::bail!("放置图案、引用场景材质、清除指定区域三者只能选择一项"),
        }
    }

    fn apply(self, doc: &mut Document, shot: Option<usize>, face: Face) -> Result<bool> {
        let (at, pattern) = match self {
            Self::Region(at, pattern) => (at, pattern),
            Self::Material { row, at } => {
                let slot = doc.material_slot(row)?;
                let Some(at) = at else {
                    return Ok(doc
                        .paint_section_face(shot, face, slot, |_, _| Ok(()))?
                        .is_some());
                };
                (at, Some(Pattern::material(slot)))
            }
        };
        Ok(doc
            .edit_section(shot, face, at, pattern.map(Into::into), |_, _| Ok(()))?
            .is_some())
    }
}

/// MCP 只收内联内容。文件路径只存在于本机 CLI，不能借用这个入口读任意文件。
#[derive(Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
enum Hatch {
    Lines {
        /// PAT 正文（非文件路径）；没有单位声明时按毫米解释。
        pat: String,
        /// 图案名称；包含多个条目时必填。
        pattern: Option<String>,
        /// 每 PAT 单位对应的实际米数；指定后覆盖文件声明。
        unit_m: Option<f64>,
        /// 框面原点起算的 [u, v] 米数。临时出图省略时对全部实区应用。
        at_m: Option<Point>,
    },
    Picture {
        /// PNG、JPEG 或 WebP 的标准 Base64，不带 data: 前缀。
        image_base64: String,
        /// 整幅平铺宽度（米），默认 1 米，按原宽高比铺排。
        width_m: Option<f64>,
        at_m: Option<Point>,
    },
}

struct Placement {
    pattern: Pattern,
    at_m: Option<Point>,
}

impl Hatch {
    fn prepare(self) -> Result<Placement> {
        let (pattern, at_m) = match self {
            Self::Lines {
                pat,
                pattern,
                unit_m,
                at_m,
            } => (Pattern::parse(&pat, pattern.as_deref(), unit_m)?, at_m),
            Self::Picture {
                image_base64,
                width_m,
                at_m,
            } => (
                Pattern::inline_image(&image_base64, width_m.unwrap_or(Pattern::DEFAULT_WIDTH_M))?,
                at_m,
            ),
        };
        Ok(Placement { pattern, at_m })
    }
}

impl Request {
    pub(super) fn export(self, importer: &Importers, input: &Path, root: &Path) -> Result<Value> {
        let path = output_path(root, &self.name)?;
        export(
            importer,
            input,
            &path,
            self.shot,
            self.number,
            self.face,
            (
                self.hatch.map(Hatch::prepare).transpose()?,
                self.highlight_m,
            ),
        )
    }
}

pub(super) fn cli(
    importer: &Importers,
    input: &Path,
    mut args: impl Iterator<Item = OsString>,
    persist: bool,
) -> Result<Value> {
    let path = std::path::absolute(PathBuf::from(args.next().context("需要新输出文件路径")?))?;
    let (mut shot, mut number, mut face) = (None, None, None);
    let (mut pat, mut pattern, mut unit_m, mut at_m) = (None, None, None, None);
    let (mut image, mut width_m) = (None, None);
    let (mut clear, mut highlight) = (false, None);
    let (mut material_row, mut whole_face) = (None, false);
    while let Some(flag) = args.next() {
        let arg = flag.to_str().context("参数名无效")?;
        if arg == "--clear" && persist && !clear {
            clear = true;
            continue;
        }
        if arg == "--whole-face" && persist && !whole_face {
            whole_face = true;
            continue;
        }
        let value = args
            .next()
            .with_context(|| format!("{arg} 缺少值"))?
            .into_string()
            .map_err(|_| anyhow::anyhow!("{arg} 参数编码无效"))?;
        match arg {
            "--box" if number.is_none() => {
                number = Some(value.parse().context("--box 需从 1 开始")?)
            }
            "--shot" if shot.is_none() => shot = Some(value.parse().context("--shot 需从 1 开始")?),
            "--face" if face.is_none() => {
                face = Some(serde_json::from_value(Value::String(value))?)
            }
            "--material-row" if persist && material_row.is_none() => {
                material_row = Some(
                    value
                        .parse()
                        .context("--material-row 需要从 0 开始的行号")?,
                );
            }
            "--pat" if pat.is_none() => pat = Some(value),
            "--image" if image.is_none() => image = Some(value),
            "--width-m" if width_m.is_none() => {
                width_m = Some(value.parse().context("--width-m 需要图片平铺宽度（米）")?)
            }
            "--pattern" if pattern.is_none() => pattern = Some(value),
            "--unit-m" if unit_m.is_none() => {
                unit_m = Some(value.parse().context("--unit-m 需要每单位米数")?)
            }
            "--at-m" | "--highlight-m"
                if (arg == "--at-m" && at_m.is_none())
                    || (arg == "--highlight-m" && !persist && highlight.is_none()) =>
            {
                let (u, v) = value
                    .split_once(',')
                    .with_context(|| format!("{arg} 需要 u,v 两个米制数值"))?;
                let point = Some([
                    u.trim().parse().context("截面 u 坐标无效")?,
                    v.trim().parse().context("截面 v 坐标无效")?,
                ]);
                if arg == "--at-m" {
                    at_m = point;
                } else {
                    highlight = point;
                }
            }
            _ => anyhow::bail!("未知或重复的截面参数：{arg}"),
        }
    }
    let number = number.context("请指定 --box 生效框序号")?;
    let face = face.context("请指定 --face，如 y-min")?;
    ensure!(
        !(pat.is_some() && image.is_some()),
        "--pat 与 --image 只能选择一个"
    );
    let filling = pat.is_some() || image.is_some();
    ensure!(!clear || !filling, "清除图案不能同时指定填充");
    ensure!(
        !filling || highlight.is_none(),
        "高亮与临时图案不能同时指定"
    );
    ensure!(
        image.is_some() || width_m.is_none(),
        "--width-m 需要 --image"
    );
    ensure!(
        pat.is_some() || (pattern.is_none() && unit_m.is_none()),
        "--pattern 和 --unit-m 需要 --pat"
    );
    ensure!(
        !whole_face || material_row.is_some(),
        "--whole-face 需要 --material-row"
    );
    ensure!(
        material_row.is_none() || !(filling || clear),
        "场景材质不能与图片、PAT 或清除混用"
    );
    let hatch = if let Some(path) = pat {
        Some(
            Hatch::Lines {
                pat: read_pat(Path::new(&path))?,
                pattern,
                unit_m,
                at_m,
            }
            .prepare()?,
        )
    } else if let Some(path) = image {
        let pattern = Pattern::read_image(
            Path::new(&path),
            width_m.unwrap_or(Pattern::DEFAULT_WIDTH_M),
        )?;
        Some(Placement { pattern, at_m })
    } else {
        ensure!(
            at_m.is_none() || clear || material_row.is_some(),
            "请用 --pat、--image 或 --material-row 指定填充"
        );
        None
    };
    if persist {
        let clear_at = if clear {
            Some(at_m.context("清除图案需要 --at-m")?)
        } else {
            None
        };
        let edit = Edit::new(
            hatch,
            clear_at,
            material_row,
            material_row.and(at_m),
            whole_face,
        )?;
        save(importer, input, &path, shot, number, face, edit)
    } else {
        export(
            importer,
            input,
            &path,
            shot,
            number,
            face,
            (hatch, highlight),
        )
    }
}

fn save(
    importer: &Importers,
    input: &Path,
    path: &Path,
    shot: Option<NonZeroUsize>,
    number: NonZeroUsize,
    face: Side,
    edit: Edit,
) -> Result<Value> {
    ensure!(!path.try_exists()?, "目标已存在，请使用新文件名");
    let mut doc = importer.open(input)?;
    let changed = edit.apply(&mut doc, shot.map(NonZeroUsize::get), face.face(number))?;
    let snapshot = doc.export_snapshot(None)?;
    drop(doc);
    snapshot.save(path)?;
    let mut result = snapshot.summary();
    result["path"] = json!(path);
    result["changed"] = json!(changed);
    Ok(result)
}

fn export(
    importer: &Importers,
    input: &Path,
    path: &Path,
    shot: Option<NonZeroUsize>,
    number: NonZeroUsize,
    face: Side,
    (hatch, highlight): (Option<Placement>, Option<Point>),
) -> Result<Value> {
    ensure!(
        hatch.is_none() || highlight.is_none(),
        "高亮与临时图案不能同时指定"
    );
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("svg")),
        "请使用 .svg 文件名"
    );
    ensure!(!path.try_exists()?, "目标已存在，请使用新文件名");
    let dir = path.parent().context("缺少输出目录")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).context("无法在目标目录建立截面稿")?;
    let section = importer
        .open(input)?
        .section(shot.map(NonZeroUsize::get), face.face(number))?;
    let out = BufWriter::new(tmp.as_file_mut());
    let stats = match hatch {
        Some(h) => section.write_pattern_svg(out, &h.pattern, h.at_m)?,
        None if let Some(at) = highlight => section.write_highlight_svg(out, at)?,
        None => section.write_svg(out)?,
    };
    let frame = section.frame;
    let result = json!({"path":path,"shot":shot,"box":number,"face":face,"section":stats,
        "frame":{"origin_m":frame.world([0.,0.]).to_array(),"u":frame.u.to_array(),"v":frame.v.to_array(),"outward":frame.outward.to_array()}});
    tmp.persist_noclobber(path)
        .map_err(|e| e.error)
        .context("截面发布失败，请检查目录或换新文件名")?;
    Ok(result)
}
