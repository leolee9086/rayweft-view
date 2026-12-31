//! 全景取景与重投影：六个同源立方体面（各 90° 视场）拼成 360°×180° 等距柱状 2:1 成片。
//! 这里只有纯几何与像素搬运，不碰设备、文件或渲染会话，可以脱离窗口和显卡单独验收。
//! 全景坐标系：x 是当前相机朝向的右手方向（forward × up），y 是世界上方，z 是水平前方。
//! 等距柱状：u 从左到右，中心 u = 0.5 正对当前相机朝向；v 从上到下，v = 0.5 是地平线，
//! v = 0 是天顶、v = 1 是天底。左右两端 u = 0 与 u = 1 指向同一方向，因此天然无竖直接缝。

pub const FACE_COUNT: usize = 6;
pub const FACE_FOV_DEGREES: f32 = 90.0;
/// 面顺序固定，供进度文案与目录名使用。
pub const FACE_NAMES: [&str; FACE_COUNT] = ["front", "right", "back", "left", "top", "bottom"];

pub type Vec3 = [f32; 3];

#[inline]
fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
#[inline]
fn scale(a: Vec3, s: f32) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
#[inline]
fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
#[inline]
fn normalize(a: Vec3) -> Vec3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 {
        scale(a, 1.0 / l)
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// 每个面在全景坐标系里的 (right, up, forward)；right = up × forward，与引擎相机基同手性。
pub const FACES: [(Vec3, Vec3, Vec3); FACE_COUNT] = [
    ([1., 0., 0.], [0., 1., 0.], [0., 0., 1.]),
    ([0., 0., -1.], [0., 1., 0.], [1., 0., 0.]),
    ([-1., 0., 0.], [0., 1., 0.], [0., 0., -1.]),
    ([0., 0., 1.], [0., 1., 0.], [-1., 0., 0.]),
    ([1., 0., 0.], [0., 0., -1.], [0., 1., 0.]),
    ([1., 0., 0.], [0., 0., 1.], [0., -1., 0.]),
];

/// 由相机朝向求全景基准（水平前方、右、上）。俯仰只影响水平前方，天顶始终在世界竖直方向。
#[cfg(test)]
pub fn heading(forward: Vec3, world_up: Vec3) -> Result<(Vec3, Vec3, Vec3), String> {
    let up = normalize(world_up);
    let flat = add(forward, scale(up, -dot(forward, up)));
    if dot(flat, flat) < 1e-8 {
        return Err("相机正对天顶或天底，无法确定全景水平朝向".into());
    }
    let z = normalize(flat);
    // 引擎相机朝局部 -Z：forward × up 才是画面右侧，写反会让整幅全景左右镜像。
    let x = normalize(cross(z, up));
    Ok((x, up, z))
}

/// 把面在基准坐标里的轴换到世界坐标。
pub fn face_axes_world(face: usize, base: (Vec3, Vec3, Vec3)) -> (Vec3, Vec3, Vec3) {
    let (r, u, f) = FACES[face];
    let to_world = |a: Vec3| {
        let (x, y, z) = base;
        add(add(scale(x, a[0]), scale(y, a[1])), scale(z, a[2]))
    };
    (to_world(r), to_world(u), to_world(f))
}

/// 面内归一化像素坐标（x 向右、y 向下）指向的方向。
#[cfg(test)]
pub fn face_direction(face: usize, sx: f32, sy: f32) -> Vec3 {
    let (r, u, f) = FACES[face];
    let x = 2.0 * sx - 1.0;
    let y = 1.0 - 2.0 * sy;
    normalize(add(f, add(scale(r, x), scale(u, y))))
}

/// 方向落在哪个面，以及面内连续像素坐标（各在 0..1）。零向量按正面中心处理。
pub fn project(direction: Vec3) -> (usize, f32, f32) {
    if dot(direction, direction) == 0.0 {
        return (0, 0.5, 0.5);
    }
    let d = normalize(direction);
    let (ax, ay, az) = (d[0].abs(), d[1].abs(), d[2].abs());
    let face = if az >= ax && az >= ay {
        if d[2] >= 0.0 { 0 } else { 2 }
    } else if ax >= ay {
        if d[0] >= 0.0 { 1 } else { 3 }
    } else if d[1] >= 0.0 {
        4
    } else {
        5
    };
    let (r, u, f) = FACES[face];
    // 选面条件保证 f 分量是最大的，z 不会接近零。
    let z = dot(d, f);
    let sx = 0.5 + 0.5 * dot(d, r) / z;
    let sy = 0.5 - 0.5 * dot(d, u) / z;
    (face, sx.clamp(0.0, 1.0), sy.clamp(0.0, 1.0))
}

/// 等距柱状像素中心（u、v 均在 0..1）指向的方向。
pub fn equirect_direction(u: f32, v: f32) -> Vec3 {
    let lon = (u - 0.5) * std::f32::consts::TAU;
    let lat = (0.5 - v) * std::f32::consts::PI;
    let (sl, cl) = lat.sin_cos();
    let (so, co) = lon.sin_cos();
    [so * cl, sl, co * cl]
}

/// 等距柱状画幅必须是 2:1 的偶数宽。
pub fn validate_size([w, h]: [u32; 2]) -> Result<(), String> {
    if w < 64 || h < 32 {
        return Err(format!("全景画幅过小：{w}×{h}"));
    }
    if w % 2 != 0 || h != w / 2 {
        return Err(format!("全景等距柱状画幅必须为 2:1：{w}×{h}"));
    }
    if w > 32768 {
        return Err(format!("全景宽度超过 32768：{w}"));
    }
    Ok(())
}

/// 每面边长：等距柱状宽度的四分之一让赤道处与面像素 1:1，夹在 64..=4096。
pub fn face_size([w, _]: [u32; 2]) -> u32 {
    (w / 4).clamp(64, 4096)
}

/// 双线性采样一个面。越界坐标钳到面内：面边缘正好是 45° 方向，
/// 相邻面在该方向上连续，钳位只影响最外半个像素。
fn sample<T: Copy + Into<f32>>(face: &[T], side: u32, sx: f32, sy: f32, out: &mut [f32; 4]) {
    let n = side as i64;
    let fx = sx * side as f32 - 0.5;
    let fy = sy * side as f32 - 0.5;
    let x0 = fx.floor();
    let y0 = fy.floor();
    let tx = fx - x0;
    let ty = fy - y0;
    let clamp = |v: i64| v.clamp(0, n - 1) as usize;
    let (x0i, x1i) = (clamp(x0 as i64), clamp(x0 as i64 + 1));
    let (y0i, y1i) = (clamp(y0 as i64), clamp(y0 as i64 + 1));
    let at = |x: usize, y: usize| -> &[T] {
        let i = (y * side as usize + x) * 4;
        &face[i..i + 4]
    };
    let (p00, p10, p01, p11) = (at(x0i, y0i), at(x1i, y0i), at(x0i, y1i), at(x1i, y1i));
    for c in 0..4 {
        let top: f32 = p00[c].into() + (p10[c].into() - p00[c].into()) * tx;
        let bottom: f32 = p01[c].into() + (p11[c].into() - p01[c].into()) * tx;
        out[c] = top + (bottom - top) * ty;
    }
}

/// 六个面（每面 side×side 的 RGBA f32 或 BGRA u8，行主序）是否满足重投影前提。
pub fn validate_faces<T>(equirect: [u32; 2], side: u32, faces: &[&[T]]) -> Result<(), String> {
    validate_size(equirect)?;
    if side < 16 {
        return Err(format!("面边长过小：{side}"));
    }
    if faces.len() != FACE_COUNT {
        return Err(format!("需要 {FACE_COUNT} 个面，实际 {}", faces.len()));
    }
    let need = side as usize * side as usize * 4;
    for (i, face) in faces.iter().enumerate() {
        if face.len() != need {
            return Err(format!(
                "第 {} 面 {} 像素应有 {need} 个分量，实际 {}",
                FACE_NAMES[i],
                side,
                face.len()
            ));
        }
    }
    Ok(())
}

/// 生成等距柱状的一行（y 行，row 长度 = 宽 × 4）。调用方复用同一缓冲，整幅不必驻留内存。
pub fn stitch_row<T: Copy + Into<f32>>(
    equirect: [u32; 2],
    side: u32,
    faces: &[&[T]],
    y: u32,
    row: &mut [f32],
) -> Result<(), String> {
    validate_faces(equirect, side, faces)?;
    let [w, h] = equirect;
    if y >= h {
        return Err(format!("全景行越界：{y} / {h}"));
    }
    if row.len() != w as usize * 4 {
        return Err(format!("行缓冲长度应为 {}，实际 {}", w * 4, row.len()));
    }
    let v = (y as f32 + 0.5) / h as f32;
    let mut px = [0f32; 4];
    for (x, cell) in row.chunks_exact_mut(4).enumerate() {
        let u = (x as f32 + 0.5) / w as f32;
        let (face, sx, sy) = project(equirect_direction(u, v));
        sample(faces[face], side, sx, sy, &mut px);
        cell.copy_from_slice(&px);
    }
    Ok(())
}

/// 整幅重投影（小图与验收用）。大图请逐行调用 [`stitch_row`]。
#[cfg(test)]
pub fn stitch(equirect: [u32; 2], side: u32, faces: &[&[f32]]) -> Result<Vec<f32>, String> {
    validate_faces(equirect, side, faces)?;
    let [w, h] = equirect;
    let mut out = vec![0f32; w as usize * h as usize * 4];
    for y in 0..h {
        let start = y as usize * w as usize * 4;
        stitch_row(
            equirect,
            side,
            faces,
            y,
            &mut out[start..start + w as usize * 4],
        )?;
    }
    Ok(out)
}

/// 一个面的相机位姿：眼点、朝向四元数 (x, y, z, w)、轨道距离。GUI 与无窗共用同一份构造。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FacePose {
    pub eye: Vec3,
    pub orientation: [f32; 4],
    pub distance: f32,
}

/// 由相机朝向求全景基准。正对天顶或天底时退回相机上方向的水平分量作为水平前方，
/// 不让全景因为俯仰而失败；只有朝向退化时才报错。
pub fn heading_from(
    forward: Vec3,
    camera_up: Vec3,
    world_up: Vec3,
) -> Result<(Vec3, Vec3, Vec3), String> {
    let up = normalize(world_up);
    let mut flat = add(forward, scale(up, -dot(forward, up)));
    if dot(flat, flat) < 1e-8 {
        // 相机正对天顶或天底：相机自己的上方向必然水平，用它定水平前方。
        flat = add(camera_up, scale(up, -dot(camera_up, up)));
    }
    if dot(flat, flat) < 1e-8 {
        return Err("相机朝向退化，无法确定全景水平朝向".into());
    }
    let z = normalize(flat);
    let x = normalize(cross(z, up));
    Ok((x, up, z))
}

/// 六面的相机位姿：同一眼点、各 90° 视场、1:1 画幅，朝向覆盖整个球面。
/// GUI 与无窗口共用这一个函数，避免两处各写一套朝向而悄悄镜像。
pub fn face_poses(
    forward: Vec3,
    camera_up: Vec3,
    world_up: Vec3,
    eye: Vec3,
    distance: f32,
) -> Result<[FacePose; FACE_COUNT], String> {
    let base = heading_from(forward, camera_up, world_up)?;
    let mut out = [FacePose {
        eye,
        orientation: [0.0, 0.0, 0.0, 1.0],
        distance,
    }; FACE_COUNT];
    for (face, slot) in out.iter_mut().enumerate() {
        let (right, up, fwd) = face_axes_world(face, base);
        *slot = FacePose {
            eye,
            orientation: quaternion(right, up, fwd),
            distance,
        };
    }
    Ok(out)
}

/// 引擎相机朝局部 -Z：把 (right, up, -forward) 作为旋转矩阵三列换成四元数。
fn quaternion(right: Vec3, up: Vec3, forward: Vec3) -> [f32; 4] {
    let z = scale(forward, -1.0);
    let (m00, m01, m02) = (right[0], up[0], z[0]);
    let (m10, m11, m12) = (right[1], up[1], z[1]);
    let (m20, m21, m22) = (right[2], up[2], z[2]);
    let trace = m00 + m11 + m22;
    if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }
    fn close_dir(a: Vec3, b: Vec3, eps: f32) -> bool {
        close(a[0], b[0], eps) && close(a[1], b[1], eps) && close(a[2], b[2], eps)
    }

    #[test]
    fn equirect_center_is_forward_and_edges_wrap() {
        assert!(close_dir(equirect_direction(0.5, 0.5), [0., 0., 1.], 1e-6));
        // 左右两端是同一方向：没有竖直接缝。
        for v in [0.1f32, 0.5, 0.9] {
            assert!(close_dir(
                equirect_direction(0.0, v),
                equirect_direction(1.0, v),
                1e-5
            ));
        }
        // 右侧 90°。
        assert!(close_dir(equirect_direction(0.75, 0.5), [1., 0., 0.], 1e-5));
        assert!(close_dir(
            equirect_direction(0.25, 0.5),
            [-1., 0., 0.],
            1e-5
        ));
    }

    #[test]
    fn equirect_poles_are_stable_for_every_column() {
        let w = 128u32;
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let top = equirect_direction(u, 0.0);
            assert!(
                top[1] > 0.99 && top[0].abs() < 0.05,
                "天顶方向不稳定：{top:?}"
            );
            let bottom = equirect_direction(u, 1.0);
            assert!(bottom[1] < -0.99, "天底方向不稳定：{bottom:?}");
            for d in [top, bottom] {
                assert!(d.iter().all(|v| v.is_finite()));
            }
        }
        // 极点像素落在顶/底面内且可投影。
        let (face, sx, sy) = project(equirect_direction(0.3, 0.0));
        assert_eq!(face, 4);
        assert!(sx.is_finite() && sy.is_finite());
    }

    #[test]
    fn every_direction_round_trips_through_its_face() {
        let mut seen = [0usize; FACE_COUNT];
        let (w, h) = (240u32, 120u32);
        for y in 0..h {
            for x in 0..w {
                let u = (x as f32 + 0.5) / w as f32;
                let v = (y as f32 + 0.5) / h as f32;
                let d = equirect_direction(u, v);
                let (face, sx, sy) = project(d);
                seen[face] += 1;
                assert!((0.0..=1.0).contains(&sx) && (0.0..=1.0).contains(&sy));
                let back = face_direction(face, sx, sy);
                assert!(
                    close_dir(d, back, 2e-3),
                    "{d:?} -> {face} ({sx},{sy}) -> {back:?}"
                );
            }
        }
        assert!(seen.iter().all(|&n| n > 100), "六个面都要被覆盖：{seen:?}");
    }

    #[test]
    fn heading_follows_camera_and_rejects_vertical_look() {
        let (r, u, f) = heading([0., 0., 1.], [0., 1., 0.]).unwrap();
        assert!(close_dir(r, [-1., 0., 0.], 1e-6));
        assert!(close_dir(u, [0., 1., 0.], 1e-6));
        assert!(close_dir(f, [0., 0., 1.], 1e-6));
        // 相机低头 30°：水平前方不变，天顶仍在世界竖直方向。
        let (r, u, f) = heading([0., -0.5, 0.8660254], [0., 1., 0.]).unwrap();
        assert!(close_dir(r, [-1., 0., 0.], 1e-5));
        assert!(close_dir(u, [0., 1., 0.], 1e-5));
        assert!(close_dir(f, [0., 0., 1.], 1e-5));
        // 转向 +X：正面轴跟着转，右轴变成 +Z。
        let base = heading([1., 0., 0.], [0., 1., 0.]).unwrap();
        let (_, _, front) = face_axes_world(0, base);
        assert!(close_dir(front, [1., 0., 0.], 1e-6));
        let (right, _, _) = face_axes_world(0, base);
        assert!(close_dir(right, [0., 0., 1.], 1e-6));
        assert!(heading([0., 1., 0.], [0., 1., 0.]).is_err());
    }

    #[test]
    fn face_axes_are_orthonormal_right_handed() {
        for face in 0..FACE_COUNT {
            let (r, u, f) = FACES[face];
            assert!(close(dot(r, r), 1.0, 1e-6));
            assert!(close(dot(u, u), 1.0, 1e-6));
            assert!(close(dot(f, f), 1.0, 1e-6));
            assert!(close(dot(r, u), 0.0, 1e-6));
            assert!(close(dot(r, f), 0.0, 1e-6));
            assert!(close(dot(u, f), 0.0, 1e-6));
            // 全景坐标系是 (右, 上, 前) 的左手基（x = forward × up），这里只校验三轴两两正交归一、
            // 并且表内的右轴确实是 上 × 前（代数上）。换到世界坐标后 right × up = -forward，与引擎相机一致。
            assert!(close_dir(cross(u, f), r, 1e-6), "{face} 面基方向不对");
            // 面中心方向就是该面朝向。
            assert!(close_dir(face_direction(face, 0.5, 0.5), f, 1e-6));
        }
    }

    #[test]
    fn size_rules_require_two_to_one() {
        assert!(validate_size([8192, 4096]).is_ok());
        assert!(validate_size([4096, 2048]).is_ok());
        assert!(validate_size([8192, 4000]).is_err());
        assert!(validate_size([8191, 4095]).is_err());
        assert!(validate_size([32, 16]).is_err());
        assert_eq!(face_size([8192, 4096]), 2048);
        assert_eq!(face_size([4096, 2048]), 1024);
        assert_eq!(face_size([128, 64]), 64);
        assert_eq!(face_size([32768, 16384]), 4096);
    }

    fn solid(face: usize, side: u32) -> Vec<f32> {
        let c = [(face as f32 + 1.0) / 10.0, 0.25, 0.5, 1.0];
        let mut v = vec![0f32; (side * side * 4) as usize];
        for px in v.chunks_exact_mut(4) {
            px.copy_from_slice(&c);
        }
        v
    }

    #[test]
    fn solid_faces_land_in_the_expected_directions() {
        let side = 32u32;
        let eq = [128u32, 64u32];
        let faces: Vec<Vec<f32>> = (0..FACE_COUNT).map(|f| solid(f, side)).collect();
        let refs: Vec<&[f32]> = faces.iter().map(|v| v.as_slice()).collect();
        let out = stitch(eq, side, &refs).unwrap();
        let at = |u: f32, v: f32| -> [f32; 4] {
            let x = (u * eq[0] as f32) as usize;
            let y = (v * eq[1] as f32) as usize;
            let i = (y * eq[0] as usize + x) * 4;
            [out[i], out[i + 1], out[i + 2], out[i + 3]]
        };
        let color = |f: usize| (f as f32 + 1.0) / 10.0;
        assert!(close(at(0.5, 0.5)[0], color(0), 1e-3), "中心应是正面");
        assert!(close(at(0.75, 0.5)[0], color(1), 1e-3), "右侧应是右面");
        assert!(close(at(0.25, 0.5)[0], color(3), 1e-3), "左侧应是左面");
        assert!(close(at(0.5, 0.02)[0], color(4), 1e-3), "上方应是顶面");
        assert!(close(at(0.5, 0.98)[0], color(5), 1e-3), "下方应是底面");
        // 背面与左右边界。
        let left_edge = at(0.0, 0.5)[0];
        let right_edge = at(0.999, 0.5)[0];
        assert!(close(left_edge, right_edge, 1e-3), "接缝两侧必须一致");
        assert!(out.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn continuous_scene_has_no_visible_step_at_face_or_seam() {
        let side = 64u32;
        let eq = [256u32, 128u32];
        // 用方向本身当颜色：真实场景在面边界连续，重投影后也应当连续。
        let faces: Vec<Vec<f32>> = (0..FACE_COUNT)
            .map(|f| {
                let mut v = vec![0f32; (side * side * 4) as usize];
                for y in 0..side {
                    for x in 0..side {
                        let sx = (x as f32 + 0.5) / side as f32;
                        let sy = (y as f32 + 0.5) / side as f32;
                        let d = face_direction(f, sx, sy);
                        let i = ((y * side + x) * 4) as usize;
                        v[i] = d[0];
                        v[i + 1] = d[1];
                        v[i + 2] = d[2];
                        v[i + 3] = 1.0;
                    }
                }
                v
            })
            .collect();
        let refs: Vec<&[f32]> = faces.iter().map(|v| v.as_slice()).collect();
        let out = stitch(eq, side, &refs).unwrap();
        let w = eq[0] as usize;
        let h = eq[1] as usize;
        let mut worst = 0f32;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let j = (y * w + (x + 1) % w) * 4;
                let step = (out[i] - out[j]).abs().max((out[i + 2] - out[j + 2]).abs());
                worst = worst.max(step);
            }
        }
        // 相邻像素方向差的上界约 2π/w；面边界只允许双线性误差，不允许跳变。
        let bound = 6.0 * std::f32::consts::PI / w as f32;
        assert!(worst < bound, "横向出现跳变：{worst} > {bound}");
        // 极点行同样连续且有限。
        for x in 0..w {
            let i = x * 4;
            assert!(out[i].is_finite() && out[i + 1].is_finite() && out[i + 2].is_finite());
        }
    }

    #[test]
    fn stitch_row_matches_full_stitch_and_rejects_bad_input() {
        let side = 16u32;
        let eq = [64u32, 32u32];
        let faces: Vec<Vec<f32>> = (0..FACE_COUNT).map(|f| solid(f, side)).collect();
        let refs: Vec<&[f32]> = faces.iter().map(|v| v.as_slice()).collect();
        let full = stitch(eq, side, &refs).unwrap();
        let mut row = vec![0f32; eq[0] as usize * 4];
        for y in 0..eq[1] {
            stitch_row(eq, side, &refs, y, &mut row).unwrap();
            let start = y as usize * eq[0] as usize * 4;
            assert_eq!(row.as_slice(), &full[start..start + row.len()]);
        }
        assert!(stitch_row(eq, side, &refs, eq[1], &mut row).is_err());
        let mut short = vec![0f32; 4];
        assert!(stitch_row(eq, side, &refs, 0, &mut short).is_err());
        assert!(validate_faces(eq, side, &refs[..5]).is_err());
        let mut bad = faces.clone();
        bad[2].pop();
        let bad_refs: Vec<&[f32]> = bad.iter().map(|v| v.as_slice()).collect();
        assert!(validate_faces(eq, side, &bad_refs).is_err());
        assert!(validate_size([64, 30]).is_err());
    }

    fn rotate(q: [f32; 4], v: Vec3) -> Vec3 {
        let qv = [q[0], q[1], q[2]];
        let t = scale(cross(qv, v), 2.0);
        add(add(v, scale(t, q[3])), cross(qv, t))
    }

    #[test]
    fn face_poses_cover_sphere_and_survive_vertical_camera() {
        let eye = [1.0, 2.0, 3.0];
        let poses =
            face_poses([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0], eye, 5.0).unwrap();
        let base = heading_from([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        for (face, pose) in poses.iter().enumerate() {
            assert_eq!(pose.eye, eye);
            assert!((pose.distance - 5.0).abs() < 1e-6);
            let (r, u, f) = face_axes_world(face, base);
            // 相机朝局部 -Z：旋转后局部 -Z 必须落在该面朝向，局部 X/Y 落在右/上。
            assert!(
                close_dir(rotate(pose.orientation, [0.0, 0.0, -1.0]), f, 1e-4),
                "{face} 面朝向不对"
            );
            assert!(
                close_dir(rotate(pose.orientation, [1.0, 0.0, 0.0]), r, 1e-4),
                "{face} 面右轴不对"
            );
            assert!(
                close_dir(rotate(pose.orientation, [0.0, 1.0, 0.0]), u, 1e-4),
                "{face} 面上轴不对"
            );
            let n: f32 = pose.orientation.iter().map(|v| v * v).sum();
            assert!((n - 1.0).abs() < 1e-4, "{face} 面四元数未归一");
        }
        // 相机正对天顶或天底：仍给出完整六面，水平前方退回到相机上方向。
        let zenith =
            face_poses([0.0, 1.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], eye, 5.0).unwrap();
        assert!(
            zenith
                .iter()
                .all(|p| p.orientation.iter().all(|v| v.is_finite()))
        );
        let nadir = face_poses([0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], eye, 5.0);
        assert!(nadir.is_ok());
        // 朝向完全退化才报错。
        assert!(face_poses([0.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0], eye, 5.0).is_err());
    }
}
