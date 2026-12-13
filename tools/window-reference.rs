//! window-lab.py 的独立 CPU 路径积分参考。仅针对该解析几何与指定标定材质。
//! rustc --edition 2024 -O tools/window-reference.rs -o target/window-reference.exe
//! 每条轨迹随机覆盖中心 30×30 像素的连续 footprint，按实际出窗反弹次序统计。
use std::f64::consts::{PI, TAU};
type V = [f64; 3];
const DEPTH: usize = 24;
const GROUPS: usize = 12;
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        (((z ^ (z >> 31)) >> 12) as f64 + 0.5) / 4503599627370496.
    }
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn fresnel(c: f64) -> f64 {
    0.04 + 0.96 * (1. - c).powi(5)
}
// roughness=1 时 D=1/π、V=1/(2(NoV+NoL))。方向反射率用独立双精度半球数值积分，
// 不读取引擎 LUT。关闭多次散射补偿，与 cinematic 预设相同。
fn directional_albedo() -> Vec<f64> {
    (0..=512)
        .map(|i| {
            let v = i as f64 / 512.;
            let mut sum = 0.;
            for j in 0..128 {
                let l = (j as f64 + 0.5) / 128.;
                let t = ((1. - v * v) * (1. - l * l)).sqrt();
                for k in 0..128 {
                    let vl = v * l + t * ((k as f64 + 0.5) * PI / 128.).cos();
                    sum += fresnel(((1. + vl) * 0.5).sqrt()) * l / (v + l);
                }
            }
            sum / (128. * 128.)
        })
        .collect()
}
#[derive(Clone, Copy, Debug)]
enum Room {
    Closed,
    Window,
    Open,
    Double,
}
// 当前点已在表面。只取射线方向的远侧平面，避免数值自交，不复用产品三角求交代码。
fn hit(p: V, d: V, room: Room) -> Option<(V, usize, f64)> {
    let mut t = f64::INFINITY;
    let mut axis = 0;
    for a in 0..3 {
        let side = [2.0_f64, 1.5, 2.][a].copysign(d[a]);
        if d[a] != 0. {
            let s = (side - p[a]) / d[a];
            if s < t {
                t = s;
                axis = a;
            }
        }
    }
    if matches!(room, Room::Double) && p[2] * d[2] < 0. {
        let s = -p[2] / d[2];
        if s < t && p[0] + s * d[0] <= 1. {
            return Some(([p[0] + s * d[0], p[1] + s * d[1], 0.], 2, -d[2].signum()));
        }
    }
    let q = std::array::from_fn(|a| p[a] + t * d[a]);
    if axis == 2
        && d[2] > 0.
        && (matches!(room, Room::Open)
            || (!matches!(room, Room::Closed) && q[0].abs() < 1. && q[1].abs() < 0.75))
    {
        return None;
    }
    Some((q, axis, -d[axis].signum()))
}
fn batch(room: Room, lut: &[f64], seed: u64, n: usize, region: [f64; 3]) -> [f64; DEPTH + 1] {
    let mut rng = Rng(seed);
    let mut sums = [0.; DEPTH + 1];
    let unit = (PI / 8.).tan() / 90.;
    for _ in 0..n {
        let x = (region[0] + (rng.next() - 0.5) * region[2]) * unit;
        let y = (region[1] + (rng.next() - 0.5) * region[2]) * unit;
        let norm = (1. + x * x + y * y).sqrt();
        let mut incoming = [x / norm, y / norm, -1. / norm];
        let mut pos = [1.75 * x, 1.75 * y, -2.];
        let mut axis = 2;
        let mut sign = 1.;
        let mut weight = 1.;
        for depth in 0..DEPTH {
            let v = incoming[axis].abs();
            let r = rng.next();
            let angle = TAU * rng.next();
            let l = (1. - r).sqrt();
            let mut d = [0.; 3];
            d[axis] = l * sign;
            d[(axis + 1) % 3] = angle.cos() * r.sqrt();
            d[(axis + 2) % 3] = angle.sin() * r.sqrt();
            let idx = v * 512.;
            let k = (idx as usize).min(511);
            let e = lut[k] + (lut[k + 1] - lut[k]) * (idx - k as f64);
            let vh = ((1. - dot(incoming, d)).max(0.) * 0.5).sqrt();
            // 余弦采样后，吞吐量乘以 π BRDF；不剪光、不缓存、不降噪。
            weight *= 0.5 * (1. - e) + 0.5 * fresnel(vh) / (v + l);
            if let Some((q, a, s)) = hit(pos, d, room) {
                pos = q;
                axis = a;
                sign = s;
                incoming = d;
            } else {
                sums[depth] += weight;
                break;
            }
            if depth + 1 == DEPTH {
                sums[DEPTH] += weight;
            }
        }
    }
    sums.map(|x| x / n as f64)
}
fn main() {
    let n = std::env::args()
        .nth(1)
        .map_or(65536, |s| s.parse::<usize>().unwrap());
    assert!(n > 0);
    let lut = directional_albedo();
    if std::env::args().nth(2).as_deref() == Some("grid") {
        // 每格独立均匀积分20×20个像素；两套独立种子估计参考图自身误差底。
        for room in [Room::Window, Room::Double] {
            for rep in 0..2 {
                let values = std::thread::scope(|scope| {
                    let jobs: Vec<_> = (0..9)
                        .map(|row| {
                            let table = &lut[..];
                            scope.spawn(move || {
                                (0..16)
                                    .map(|col| {
                                        let seed = 123456789 + rep * 144 + row * 16 + col;
                                        let sums = batch(
                                            room,
                                            table,
                                            seed,
                                            n,
                                            [col as f64 * 20. - 150., 80. - row as f64 * 20., 20.],
                                        );
                                        sums[..DEPTH].iter().sum::<f64>()
                                    })
                                    .collect::<Vec<_>>()
                            })
                        })
                        .collect();
                    jobs.into_iter()
                        .flat_map(|j| j.join().unwrap())
                        .collect::<Vec<_>>()
                });
                println!("{room:?} {rep} {values:?}");
            }
        }
        return;
    }
    for room in [Room::Closed, Room::Window, Room::Open, Room::Double] {
        let runs = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..GROUPS)
                .map(|i| {
                    let table = &lut[..];
                    scope.spawn(move || batch(room, table, 1234567 + i as u64, n, [0., 0., 30.]))
                })
                .collect();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<Vec<_>>()
        });
        let mean =
            |k: usize| runs.iter().map(|a| a[..k].iter().sum::<f64>()).sum::<f64>() / GROUPS as f64;
        let total = mean(DEPTH);
        let se = (runs
            .iter()
            .map(|a| (a[..DEPTH].iter().sum::<f64>() - total).powi(2))
            .sum::<f64>()
            / ((GROUPS - 1) * GROUPS) as f64)
            .sqrt();
        println!(
            "{room:?} paths={} direct={:.8} second={:.8} first4={:.8} total={total:.8} se={se:.8} remaining={:.9}",
            n * GROUPS,
            mean(1),
            mean(2) - mean(1),
            mean(4),
            mean(DEPTH + 1) - total
        );
    }
}
#[test]
fn openings() {
    let p = [0., 0., -2.];
    let d = [0., 0., 1.];
    assert!(hit(p, d, Room::Window).is_none());
    assert!(hit(p, d, Room::Closed).is_some());
    assert_eq!(hit(p, d, Room::Double).unwrap().0, [0., 0., 0.]);
    assert!(hit(p, [0.4, 0., 1.], Room::Window).is_some());
}
