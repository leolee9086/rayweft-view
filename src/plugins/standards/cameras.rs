//! 本插件的静态相机子集：Y 向上，米，右手系，局部 -Z 为光轴。
//! USD 的胶片门、焦距单位是场景长度单位的十分之一；24 mm 在本场景中写 0.24。
use super::{
    input::{attr, children, field},
    output::tuple,
    *,
};
use crate::camera::{ClipSet, Exposure, Frame, Orbit, ViewSnapshot};
use glam::{Mat4, Vec3};
use sdf::AbstractData;

const GATE: f32 = 0.24;
const ROOT: &str = "/Model/Cameras";

pub(super) fn present(d: &dyn AbstractData) -> Result<bool> {
    Ok(d.has_spec(&sdf::Path::new(ROOT)?))
}

pub(super) fn write(out: &mut String, export: &Export) -> Result<()> {
    let views = &export.views;
    if views.active().is_none() && views.shots().is_empty() {
        return Ok(());
    }
    writeln!(out, r#"def Scope "Cameras" {{"#)?;
    if let Some(frame) = views.active() {
        write_one(out, "Active", &frame, export, 0)?;
    }
    for (i, frame) in views.shots().iter().enumerate() {
        write_one(out, &format!("Shot{}", i + 1), frame, export, i + 1)?;
    }
    writeln!(out, "}}")?;
    Ok(())
}

/// `slot`：0 是活动视图，1.. 是已保存机位。绑定与状态表使用同一套机位序号。
fn write_one(
    out: &mut String,
    name: &str,
    frame: &Frame,
    export: &Export,
    slot: usize,
) -> Result<()> {
    let matrix = frame
        .matrix()
        .to_cols_array_2d()
        .iter()
        .map(|row| tuple(row))
        .collect::<Vec<_>>()
        .join(",");
    let focal = GATE * 0.5 / (frame.vertical_fov.to_radians() * 0.5).tan();
    writeln!(
        out,
        r#"def Camera "{name}" {{
 matrix4d xformOp:transform = ({matrix})
 uniform token[] xformOpOrder = ["xformOp:transform"]
 token projection = "perspective"
 float horizontalAperture = {}
 float verticalAperture = {GATE}
 float focalLength = {focal}
 float2 clippingRange = ({}, {})
 custom float rayweft:orbitDistance = {}"#,
        GATE * frame.aspect_ratio,
        frame.near_clip(),
        Orbit::USD_FAR,
        frame.orbit_distance
    )?;
    let exposure = frame.exposure;
    writeln!(
        out,
        r#" custom token rayweft:exposureMode = "{}"
 custom float rayweft:ev100 = {}
 custom float rayweft:aperture = {}
 custom float rayweft:shutterSeconds = {}
 custom float rayweft:iso = {}
 custom float rayweft:compensation = {}"#,
        exposure.mode.as_str(),
        exposure.ev100,
        exposure.aperture,
        exposure.shutter_seconds,
        exposure.iso,
        exposure.compensation
    )?;
    if let Some(index) = frame.node {
        clips::relation(out, "node", &[index], &export.nodes)?;
    }
    match &export.display {
        Some(table) => {
            if let Some(&(_, id)) = table.bindings.iter().find(|(s, _)| *s == slot) {
                display::binding(out, id)?;
            }
            display::camera_clips(out, table, slot, &export.nodes)?;
        }
        None => {
            if let Some(ids) = frame.clips().ids() {
                // 已删除的框在当前文档可撤销；落盘只保存活目标，即使最后一个消失也写 0。
                let mut indices: Vec<_> = ids
                    .iter()
                    .filter_map(|id| export.clip_nodes.get(id).copied())
                    .collect();
                indices.sort_unstable();
                writeln!(
                    out,
                    " custom int rayweft:clipCount = {}",
                    i32::try_from(indices.len())?
                )?;
                clips::relation(out, "clips", &indices, &export.nodes)?;
            }
        }
    }
    writeln!(out, "}}")?;
    Ok(())
}

/// 返回机位快照与显示状态绑定。绑定按机位序号排列：0 是活动视图，1.. 是已保存机位；
/// 旧档没有绑定属性，也没有 /Model/Display，读取方按旧机位各自的裁剪选择迁移。
pub(super) fn read(
    d: &dyn AbstractData,
    paths: &HashMap<String, usize>,
    nodes: &[Entity],
    world: &World,
) -> Result<(ViewSnapshot, Vec<Option<u64>>)> {
    // 新档的裁剪选择属于显示状态；机位 prim 上的计数只是给旧读取器的派生副本，不再读回。
    let legacy = !display::present(d)?;
    let camera = |path: &str| -> Result<Frame> {
        let mut frame = read_one(d, path)?;
        frame.display = display::read_binding(d, path)?;
        if !legacy {
            return Ok(frame);
        }
        match attr(d, path, "rayweft:clipCount")? {
            None => ensure!(
                !d.has_spec(&sdf::Path::new(&format!("{path}.rayweft:clips"))?),
                "机位缺少裁剪框计数 {path}"
            ),
            Some(Value::Int(count)) if count >= 0 => {
                let ids = clips::read_targets(d, paths, path, "clips", count as usize)?
                    .into_iter()
                    .map(|i| {
                        nodes
                            .get(i)
                            .copied()
                            .with_context(|| format!("机位裁剪节点越界 {path}"))
                    })
                    .collect::<Result<Vec<_>>>()?;
                frame.clips = ClipSet::only(world, ids)
                    .with_context(|| format!("机位裁剪引用无效 {path}"))?;
            }
            _ => anyhow::bail!("机位裁剪框计数无效 {path}"),
        }
        Ok(frame)
    };
    let mut views = ViewSnapshot::default();
    let mut bindings: Vec<Option<u64>> = vec![None];
    let mut n = 0;
    for name in children(d, ROOT)? {
        if name == "Active" {
            let path = format!("{ROOT}/Active");
            views.active = Some(camera(&path)?);
            bindings[0] = display::read_binding(d, &path)?;
        } else if name.starts_with("Shot") {
            n += 1;
        }
    }
    // 二进制和文本层不保证相同的遍历序；按书签号读，不让 Shot10 排在 Shot2 之前。
    for i in 1..=n {
        let path = format!("{ROOT}/Shot{i}");
        let mut shot = camera(&path)?;
        if d.has_spec(&sdf::Path::new(&format!("{path}.rayweft:node"))?) {
            shot.node = Some(clips::read_targets(d, paths, &path, "node", 1)?[0]);
        }
        views.shots.push(shot);
        bindings.push(display::read_binding(d, &path)?);
    }
    Ok((views, bindings))
}

fn read_one(d: &dyn AbstractData, path: &str) -> Result<Frame> {
    ensure!(
        matches!(field(d, path, "typeName")?, Some(Value::Token(t)) if t.as_str() == "Camera"),
        "缺少相机 {path}"
    );
    ensure!(
        matches!(attr(d, path, "projection")?, Some(Value::Token(t)) if t.as_str() == "perspective"),
        "只支持透视机位 {path}"
    );
    let scalar = |name: &str| -> Result<f32> {
        let Some(Value::Float(v)) = attr(d, path, name)? else {
            anyhow::bail!("缺少 {path}.{name}")
        };
        ensure!(v.is_finite() && v > 0., "无效的 {path}.{name}");
        Ok(v)
    };
    let Some(Value::Matrix4d(m)) = attr(d, path, "xformOp:transform")? else {
        anyhow::bail!("缺少机位变换 {path}")
    };
    let matrix = Mat4::from_cols_array(&m.0.map(|x| x as f32));
    let (eye, q) = crate::transforms::camera_frame(matrix)?;
    ensure!(
        matrix.abs_diff_eq(Mat4::from_rotation_translation(q, eye), 1e-4),
        "非刚性机位 {path}"
    );
    let vertical = scalar("verticalAperture")?;
    let aspect = scalar("horizontalAperture")? / vertical;
    let fov = 2.
        * (0.5 * vertical / scalar("focalLength")?)
            .atan()
            .to_degrees();
    // 十进制文本以及反正切的舍入可能让端点偏出几个 ulp。
    ensure!(
        (4.99999..=120.00002).contains(&fov),
        "机位视角超出范围 {path}"
    );
    let base = Orbit::fit(Vec3::ZERO, Vec3::ONE, aspect);
    let near = match attr(d, path, "clippingRange")? {
        None => Orbit::NEAR, // 旧版机位没有记录裁切时保留旧版的默认视场。
        Some(Value::Vec2f(range)) => {
            let [near, far]: [f32; 2] = range.into();
            ensure!(far.is_finite() && near < far, "无效裁切范围 {path}");
            near
        }
        _ => anyhow::bail!("无效的 {path}.clippingRange 类型"),
    };
    let camera = base
        .with_vertical_fov(fov.clamp(Orbit::FOV_MIN, Orbit::FOV_MAX))?
        .with_near_clip(near)?
        .with_pose(eye, q, scalar("rayweft:orbitDistance")?)?
        .with_exposure(read_exposure(d, path)?)?;
    Frame::capture(camera, aspect)
}

/// 旧机位没有曝光属性，保持手动 EV0。已写出的属性逐项读取；缺少的项沿用默认值，
/// 类型不符或数值越界直接报错，不把损坏的曝光设置悄悄换成默认。
fn read_exposure(d: &dyn AbstractData, path: &str) -> Result<Exposure> {
    let mut exposure = Exposure::default();
    match attr(d, path, "rayweft:exposureMode")? {
        None => {}
        Some(Value::Token(mode)) => {
            exposure.mode = mode
                .as_str()
                .parse()
                .with_context(|| format!("无效的曝光模式 {path}.rayweft:exposureMode"))?;
        }
        Some(_) => anyhow::bail!("无效的 {path}.rayweft:exposureMode 类型"),
    }
    let number = |name: &str, target: &mut f32| -> Result<()> {
        match attr(d, path, name)? {
            None => {}
            Some(Value::Float(value)) => *target = value,
            Some(_) => anyhow::bail!("无效的 {path}.{name} 类型"),
        }
        Ok(())
    };
    number("rayweft:ev100", &mut exposure.ev100)?;
    number("rayweft:aperture", &mut exposure.aperture)?;
    number("rayweft:shutterSeconds", &mut exposure.shutter_seconds)?;
    number("rayweft:iso", &mut exposure.iso)?;
    number("rayweft:compensation", &mut exposure.compensation)?;
    exposure
        .validate()
        .with_context(|| format!("无效的曝光参数 {path}"))
}
