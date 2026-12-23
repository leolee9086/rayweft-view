//! 直接把闭合轮廓按偶奇规则画到透明蒙版。先裁取景锥，再做透视除法。
//! 凹区裁成几块时，共边会按偶奇规则抵消，不能把外环扇形三角化盖住孔。
use super::View;
use anyhow::{Context, Result, ensure};
use glam::DVec3;
use rayweft_view::clipping::section::{Frame, Region};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

fn clip(ring: &mut Vec<DVec3>, scratch: &mut Vec<DVec3>, n: DVec3, d: f64) {
    let Some(mut a) = ring.last().copied() else {
        return;
    };
    let mut da = a.dot(n) - d;
    scratch.clear();
    for &b in ring.iter() {
        let db = b.dot(n) - d;
        if (da < 0. && db > 0.) || (da > 0. && db < 0.) {
            scratch.push((a * db.abs() + b * da.abs()) / (da.abs() + db.abs()));
        }
        if db >= 0. {
            scratch.push(b);
        }
        a = b;
        da = db;
    }
    std::mem::swap(ring, scratch);
}

pub(super) fn raster(view: View, frame: Frame, region: &Region) -> Result<Pixmap> {
    let [w, h] = view.size.map(f64::from);
    ensure!(w > 0. && h > 0., "视口暂不可用");
    // 只用作交互提示。高分屏上限制临时纹理大小，不改变拾取和存档精度。
    let scale = (2048. / w.max(h)).min(1.);
    let [width, height] = [w, h].map(|v| (v * scale).round().max(1.) as u32);
    let cam = view.camera;
    let eye = cam.eye().as_dvec3();
    let to_eye = cam.rotation().as_dquat().conjugate();
    let ky = f64::from((cam.vertical_fov().to_radians() * 0.5).tan());
    let kx = ky * w / h;
    let mut path = PathBuilder::new();
    let (mut ring, mut scratch) = (Vec::new(), Vec::new());
    for points in region {
        ring.clear();
        ring.extend(points.iter().map(|&uv| to_eye * (frame.world(uv) - eye)));
        clip(
            &mut ring,
            &mut scratch,
            -DVec3::Z,
            f64::from(cam.near_clip()),
        );
        for n in [
            DVec3::new(1., 0., -kx),
            DVec3::new(-1., 0., -kx),
            DVec3::new(0., 1., -ky),
            DVec3::new(0., -1., -ky),
        ] {
            clip(&mut ring, &mut scratch, n, 0.);
        }
        if ring.len() < 3 {
            continue;
        }
        for (i, p) in ring.iter().enumerate() {
            let x = (0.5 * f64::from(width) * (1. - p.x / (kx * p.z))) as f32;
            let y = (0.5 * f64::from(height) * (1. + p.y / (ky * p.z))) as f32;
            if i == 0 {
                path.move_to(x, y);
            } else {
                path.line_to(x, y);
            }
        }
        path.close();
    }
    let path = path.finish().context("当前取景内没有可见的截面")?;
    let mut mask = Pixmap::new(width, height).context("无法创建截面高亮")?;
    let mut paint = Paint::default();
    paint.set_color_rgba8(255, 164, 32, 157);
    mask.fill_path(
        &path,
        &paint,
        FillRule::EvenOdd,
        Transform::identity(),
        None,
    );
    Ok(mask)
}
