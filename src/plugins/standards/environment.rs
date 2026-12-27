//! 光纬整场环境。USD DomeLight 引用线性图；不把源文件路径当作依赖，
//! 也不从曝光后的预览、显卡编号或单次成片倒推编辑参数。
use super::{input::attr, *};
use crate::environment::{Lighting, Panorama};
use sdf::AbstractData;

const ROOT: &str = "/Model/RayweftEnvironment";
const IMAGE: &str = "environment.exr";

pub(super) fn save_asset(sky: &Lighting, dir: &Path) -> Result<()> {
    sky.validate()?;
    sky.map.write_exr(&dir.join(IMAGE))
}

pub(super) fn write(out: &mut String, sky: &Lighting, folder: &str) -> Result<()> {
    writeln!(out, "custom int rayweft:environmentVersion = 1")?;
    writeln!(out, r#"def DomeLight "RayweftEnvironment" {{"#)?;
    writeln!(out, " asset inputs:texture:file = @{folder}/{IMAGE}@")?;
    writeln!(out, r#" token inputs:texture:format = "latlong""#)?;
    writeln!(out, " float inputs:exposure = {}", sky.ev)?;
    writeln!(out, " float xformOp:rotateY = {}", sky.yaw)?;
    writeln!(
        out,
        r#" uniform token[] xformOpOrder = ["xformOp:rotateY"]"#
    )?;
    writeln!(
        out,
        " custom string rayweft:sourceName = {}",
        serde_json::to_string(&sky.map.name)?
    )?;
    for (key, value) in [
        ("backgroundEV", sky.background_ev),
        ("sunPower", sky.key),
        ("sunAzimuth", sky.azimuth),
        ("sunElevation", sky.elevation),
        ("sunDiameter", sky.diameter),
    ] {
        writeln!(out, " custom float rayweft:{key} = {value}")?;
    }
    writeln!(
        out,
        " custom bool rayweft:backgroundVisible = {}",
        sky.visible
    )?;
    writeln!(out, " custom bool rayweft:sunLinked = {}", sky.linked)?;
    writeln!(out, "}}")?;
    Ok(())
}

pub(super) fn read(
    d: &dyn AbstractData,
    mut asset: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Option<Lighting>> {
    // 旧工程无此声明。新工程若只剩声明或只剩灯具，不能悄悄换回默认天空。
    match attr(d, "/Model", "rayweft:environmentVersion")? {
        None if !d.has_spec(&sdf::Path::new(ROOT)?) => return Ok(None),
        Some(Value::Int(1)) => {}
        _ => anyhow::bail!("场景环境版本缺失或不受支持"),
    }
    let number = |key| match attr(d, ROOT, key)? {
        Some(Value::Float(n)) => Ok(n),
        Some(Value::Double(n)) => Ok(n as f32),
        _ => anyhow::bail!("环境数值缺失或无效：{key}"),
    };
    let flag = |key| match attr(d, ROOT, key)? {
        Some(Value::Bool(v)) => Ok(v),
        _ => anyhow::bail!("环境开关缺失或无效：{key}"),
    };
    let Some(Value::AssetPath(file)) = attr(d, ROOT, "inputs:texture:file")? else {
        anyhow::bail!("场景缺少环境贴图引用");
    };
    let Some(Value::String(name)) = attr(d, ROOT, "rayweft:sourceName")? else {
        anyhow::bail!("场景缺少环境贴图名称");
    };
    let sky = Lighting {
        ev: number("inputs:exposure")?,
        yaw: number("xformOp:rotateY")?,
        background_ev: number("rayweft:backgroundEV")?,
        visible: flag("rayweft:backgroundVisible")?,
        key: number("rayweft:sunPower")?,
        azimuth: number("rayweft:sunAzimuth")?,
        elevation: number("rayweft:sunElevation")?,
        diameter: number("rayweft:sunDiameter")?,
        linked: flag("rayweft:sunLinked")?,
        map: Panorama::from_asset(
            name,
            asset(file.as_str()).with_context(|| format!("读取场景环境贴图 {}", file.as_str()))?,
        )
        .with_context(|| format!("解码场景环境贴图 {}", file.as_str()))?,
    };
    sky.validate()?;
    Ok(Some(sky))
}
