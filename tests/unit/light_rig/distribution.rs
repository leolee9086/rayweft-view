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
