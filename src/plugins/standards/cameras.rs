//! 本插件的静态相机子集：Y 向上，米，右手系，局部 -Z 为光轴。
//! USD 的胶片门、焦距单位是场景长度单位的十分之一；24 mm 在本场景中写 0.24。
use super::{
    input::{attr, children, field},
    output::tuple,
    *,
};
use crate::camera::{Frame, Orbit, Views};
use glam::{Mat4, Vec3};
use sdf::AbstractData;

const GATE: f32 = 0.24;
const ROOT: &str = "/Model/Cameras";

pub(super) fn write(out: &mut String, views: &Views) -> Result<()> {
    if views.active().is_none() && views.shots().is_empty() {
        return Ok(());
    }
    writeln!(out, r#"def Scope "Cameras" {{"#)?;
    if let Some(frame) = views.active() {
        write_one(out, "Active", frame)?;
    }
    for (i, frame) in views.shots().iter().enumerate() {
        write_one(out, &format!("Shot{}", i + 1), *frame)?;
    }
    writeln!(out, "}}")?;
    Ok(())
}

fn write_one(out: &mut String, name: &str, frame: Frame) -> Result<()> {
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
 custom float rayweft:orbitDistance = {}
}}"#,
        GATE * frame.aspect_ratio,
        frame.near_clip(),
        Orbit::USD_FAR,
        frame.orbit_distance
    )?;
    Ok(())
}

pub(super) fn read(d: &dyn AbstractData) -> Result<Views> {
    let mut views = Views::default();
    let mut n = 0;
    for name in children(d, ROOT)? {
        if name == "Active" {
            views.active = Some(read_one(d, &format!("{ROOT}/Active"))?);
        } else if name.starts_with("Shot") {
            n += 1;
        }
    }
    // 二进制和文本层不保证相同的遍历序；按书签号读，不让 Shot10 排在 Shot2 之前。
    for i in 1..=n {
        views.shots.push(read_one(d, &format!("{ROOT}/Shot{i}"))?);
    }
    Ok(views)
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
    let camera = base.with_vertical_fov(fov.clamp(Orbit::FOV_MIN, Orbit::FOV_MAX))?.with_near_clip(near)?.with_pose(
        eye,
        q,
        scalar("rayweft:orbitDistance")?,
    )?;
    Frame::capture(camera, aspect)
}
