//! 由 LM-63 实测角表生成配光图标。只随灯具载入预计算，不查询 GPU，不按帧重新解析。
use crate::ies::Profile;
use glam::Vec3;
use std::sync::Arc;

#[derive(Clone, Default, bevy_ecs::component::Component)]
pub struct Distribution {
    /// 每条经线或纬线的半径与该方向坎德拉值成正比，不表示照明距离。
    pub curves: Arc<[Vec<Vec3>]>,
    pub peak_cd: f32,
}

// 与 ThreeRT web_intensity 的逆映射一致：+X 横向，+Y 上向，-Z 出光。
fn direction(kind: u32, v: f32, h: f32) -> Vec3 {
    let (sv, cv) = v.to_radians().sin_cos();
    let (sh, ch) = h.to_radians().sin_cos();
    match kind {
        1 => Vec3::new(sv * ch, sv * sh, -cv),
        2 => Vec3::new(sh, sv * ch, -cv * ch),
        _ => Vec3::new(sh * cv, sv, -ch * cv),
    }
}

impl Distribution {
    pub(super) fn sample(p: &Profile, cone: Option<[f32; 2]>) -> Self {
        let mut peak = 0.0_f32;
        let mut vertex = |v: f32, h: f32| {
            let d = direction(p.kind, v, h);
            let mask = match cone {
                Some([inner, outer]) => {
                    let (a, b, z) = (outer.cos(), inner.cos(), -d.z);
                    if a == b {
                        f32::from(z >= a)
                    } else {
                        let x = ((z - a) / (b - a)).clamp(0., 1.);
                        x * x * (3. - 2. * x)
                    }
                }
                None => 1.,
            };
            let cd = p.intensity(v, h) * mask;
            peak = peak.max(cd);
            d * cd
        };
        let mut lines = Vec::<Vec<Vec3>>::new();
        // 加入峰值所在的实测平面和垂直角，避免窄束落在等距采样线之间。
        let i =
            p.cd.iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap()
                .0;
        let pv = p.vertical[i % p.vertical.len()];
        let ph = p.horizontal[i / p.vertical.len()];
        let axis = |lo: i32, hi: i32, step: usize, key: f32| {
            let mut a = (lo..=hi)
                .step_by(step)
                .map(|x| x as f32)
                .collect::<Vec<_>>();
            a.push(key);
            a.sort_by(f32::total_cmp);
            a.dedup();
            a
        };
        let (v0, v1, h0, h1) = if p.kind == 1 {
            (0, 180, 0, 360)
        } else {
            (-90, 90, -90, 90)
        };
        let vs = axis(v0, v1, 3, pv);
        let hs = axis(h0, h1, 5, ph);
        for h in axis(h0, h1, 30, ph) {
            if h == 360. {
                continue;
            }
            lines.push(vs.iter().map(|&v| vertex(v, h)).collect());
        }
        for v in axis(v0, v1, 15, pv) {
            lines.push(hs.iter().map(|&h| vertex(v, h)).collect());
        }
        if peak == 0. {
            return Self::default();
        }
        for line in &mut lines {
            for point in &mut *line {
                *point /= peak;
            }
            line.dedup_by(|a, b| a.distance_squared(*b) < 1e-8);
        }
        lines.retain(|v| v.len() > 1);
        Self {
            curves: lines.into(),
            peak_cd: peak,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn asymmetric_profile_and_mask() {
        let p = Profile {
            kind: 1,
            vertical: vec![0., 45., 90.],
            horizontal: vec![0., 180.],
            cd: vec![0., 100., 0., 0., 10., 0.],
            tilt_geometry: None,
            lumens_per_lamp: 100.,
            lamps: 1,
            meters: [0.; 3],
        };
        let d = Distribution::sample(&p, None);
        let max = |sign: f32| {
            d.curves
                .iter()
                .flatten()
                .fold(0_f32, |v, p| v.max(p.x * sign))
        };
        assert!(max(1.) > 0.7 && max(-1.) < 0.3);
        let masked = Distribution::sample(&p, Some([0.1, 0.3]));
        assert!(masked.peak_cd > 0. && masked.peak_cd < d.peak_cd);
        for kind in 1..=3 {
            assert_eq!(direction(kind, 0., 0.), Vec3::NEG_Z);
        }
        assert!((direction(1, 90., 90.) - Vec3::Y).length() < 1e-5);
    }
}
