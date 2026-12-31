//! 光纬整场环境。USD DomeLight 引用线性图；不把源文件路径当作依赖，
//! 也不从曝光后的预览、显卡编号或单次成片倒推编辑参数。
use super::{input::attr, *};
use crate::environment::{Lighting, Panorama, SUN_COLOR};
use sdf::AbstractData;

const ROOT: &str = "/Model/RayweftEnvironment";
/// 太阳（主光）的 UsdLux DistantLight，只在开启太阳色温时写出。
const SUN: &str = "/Model/RayweftSun";
const IMAGE: &str = "environment.exr";

pub(super) fn save_asset(sky: &Lighting, dir: &Path) -> Result<()> {
    sky.validate()?;
    sky.map.write_exr(&dir.join(IMAGE))
}

/// UsdLux 的色温输入。只有开启（Some）才写，未开启的档与旧输出逐字节相同。
fn color_temperature(out: &mut String, kelvin: f32) -> Result<()> {
    writeln!(out, " bool inputs:enableColorTemperature = true")?;
    writeln!(out, " float inputs:colorTemperature = {kelvin}")?;
    Ok(())
}

/// 太阳用 UsdLux DistantLight 表达：变换就是主光的旋转（DistantLight 沿本地 -Z 发光，
/// 与 rayweft 主光 +Z 指向太阳是同一次旋转），角直径、强度、颜色和色温都是标准输入。
/// 旧档和未开启太阳色温的档不写这个 prim；方向与倍率仍以 DomeLight 上的 rayweft 属性为准。
fn distant(out: &mut String, sky: &Lighting, kelvin: f32) -> Result<()> {
    writeln!(out, r#"def DistantLight "RayweftSun" {{"#)?;
    let columns = glam::Mat4::from_quat(sky.sun_rotation()).to_cols_array();
    let rows: Vec<String> = columns
        .as_chunks::<4>()
        .0
        .iter()
        .map(|v| format!("({}, {}, {}, {})", v[0], v[1], v[2], v[3]))
        .collect();
    writeln!(out, " matrix4d xformOp:transform = ({})", rows.join(", "))?;
    writeln!(
        out,
        r#" uniform token[] xformOpOrder = ["xformOp:transform"]"#
    )?;
    writeln!(out, " float inputs:intensity = {}", 2.5 * sky.key)?;
    writeln!(out, " float inputs:angle = {}", sky.diameter)?;
    writeln!(
        out,
        " color3f inputs:color = ({}, {}, {})",
        SUN_COLOR[0], SUN_COLOR[1], SUN_COLOR[2]
    )?;
    color_temperature(out, kelvin)?;
    writeln!(out, "}}")?;
    Ok(())
}

pub(super) fn write(out: &mut String, sky: &Lighting, folder: &str) -> Result<()> {
    writeln!(out, "custom int rayweft:environmentVersion = 1")?;
    writeln!(out, r#"def DomeLight "RayweftEnvironment" {{"#)?;
    writeln!(out, " asset inputs:texture:file = @{folder}/{IMAGE}@")?;
    writeln!(out, r#" token inputs:texture:format = "latlong""#)?;
    writeln!(out, " float inputs:exposure = {}", sky.ev)?;
    if let Some(k) = sky.environment_kelvin {
        color_temperature(out, k)?;
    }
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
    if let Some(k) = sky.sun_kelvin {
        distant(out, sky, k)?;
    }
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
    let number = |path: &str, key: &str| -> Result<f32> {
        match attr(d, path, key)? {
            Some(Value::Float(n)) => Ok(n),
            Some(Value::Double(n)) => Ok(n as f32),
            _ => anyhow::bail!("环境数值缺失或无效：{key}"),
        }
    };
    let flag = |path: &str, key: &str| -> Result<bool> {
        match attr(d, path, key)? {
            Some(Value::Bool(v)) => Ok(v),
            _ => anyhow::bail!("环境开关缺失或无效：{key}"),
        }
    };
    // UsdLux 的色温输入：开启时读色温；关闭或旧档没有该属性时是旧版原色（None）。
    let kelvin = |path: &str| -> Result<Option<f32>> {
        match attr(d, path, "inputs:enableColorTemperature")? {
            Some(Value::Bool(true)) => Ok(Some(number(path, "inputs:colorTemperature")?)),
            Some(Value::Bool(false)) | None => Ok(None),
            _ => anyhow::bail!("色温开关无效：{path}"),
        }
    };
    let Some(Value::AssetPath(file)) = attr(d, ROOT, "inputs:texture:file")? else {
        anyhow::bail!("场景缺少环境贴图引用");
    };
    let Some(Value::String(name)) = attr(d, ROOT, "rayweft:sourceName")? else {
        anyhow::bail!("场景缺少环境贴图名称");
    };
    let has_sun = d.has_spec(&sdf::Path::new(SUN)?);
    let sky = Lighting {
        ev: number(ROOT, "inputs:exposure")?,
        yaw: number(ROOT, "xformOp:rotateY")?,
        background_ev: number(ROOT, "rayweft:backgroundEV")?,
        visible: flag(ROOT, "rayweft:backgroundVisible")?,
        key: number(ROOT, "rayweft:sunPower")?,
        azimuth: number(ROOT, "rayweft:sunAzimuth")?,
        elevation: number(ROOT, "rayweft:sunElevation")?,
        diameter: number(ROOT, "rayweft:sunDiameter")?,
        linked: flag(ROOT, "rayweft:sunLinked")?,
        environment_kelvin: kelvin(ROOT)?,
        sun_kelvin: if has_sun { kelvin(SUN)? } else { None },
        map: Panorama::from_asset(
            name,
            asset(file.as_str()).with_context(|| format!("读取场景环境贴图 {}", file.as_str()))?,
        )
        .with_context(|| format!("解码场景环境贴图 {}", file.as_str()))?,
    };
    sky.validate()?;
    Ok(Some(sky))
}
