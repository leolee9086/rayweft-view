//! 无窗口入口。框号按当前机位中启用的独立框编号，与 Visibility 的实体序一致。
use super::{Importers, output_path};
use anyhow::{Context, Result, ensure};
use rayweft_view::{clipping::slice::Face, scene::Document, transforms::clips};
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
}

impl Request {
    pub(super) fn export(self, importer: &Importers, input: &Path, root: &Path) -> Result<Value> {
        let path = output_path(root, &self.name)?;
        export(importer, input, &path, self.shot, self.number, self.face)
    }
}

pub(super) fn cli(
    importer: &Importers,
    input: &Path,
    mut args: impl Iterator<Item = OsString>,
) -> Result<Value> {
    let path = std::path::absolute(PathBuf::from(args.next().context("需要新 SVG 路径")?))?;
    let (mut shot, mut number, mut face) = (None, None, None);
    while let Some(flag) = args.next() {
        let arg = flag.to_str().context("参数名无效")?;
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
            _ => anyhow::bail!("未知或重复的截面参数：{arg}"),
        }
    }
    export(
        importer,
        input,
        &path,
        shot,
        number.context("请指定 --box 生效框序号")?,
        face.context("请指定 --face，如 y-min")?,
    )
}

fn export(
    importer: &Importers,
    input: &Path,
    path: &Path,
    shot: Option<NonZeroUsize>,
    number: NonZeroUsize,
    face: Side,
) -> Result<Value> {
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
    let stats = section.write_svg(BufWriter::new(tmp.as_file_mut()))?;
    let frame = section.frame;
    let result = json!({"path":path,"shot":shot,"box":number,"face":face,"section":stats,
        "frame":{"origin_m":frame.world([0.,0.]).to_array(),"u":frame.u.to_array(),"v":frame.v.to_array(),"outward":frame.outward.to_array()}});
    tmp.persist_noclobber(path)
        .map_err(|e| e.error)
        .context("截面发布失败，请检查目录或换新文件名")?;
    Ok(result)
}
