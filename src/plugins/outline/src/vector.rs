//! 选区矢量稿只依赖 CPU 几何；正交视图采用相同比例，不读取帧缓冲或材质贴图。
mod mesh;
#[cfg(test)]
mod tests;
mod visibility;

use anyhow::{Context, Result, ensure};
use glam::{DVec2, DVec3, Mat4};
use mesh::Mesh;
use std::{
    io::{BufWriter, Write},
    path::Path,
};
use visibility::Occluders;

// 长度以选区最大轴长为 1，避免毫米构件和整座建筑采用同一世界空间容差。
const EPS: f64 = 1e-10;
const SCALE: f64 = 480.;

pub struct Part<'a> {
    pub world: Mat4,
    pub positions: &'a [[f32; 3]],
    pub indices: &'a [u32],
}

#[derive(Debug)]
pub struct Report {
    pub triangles: usize,
    pub segments: usize,
}

// 右手系，相机在 back 方向，屏幕向下为 -up；与宿主标准视角一致。
struct View {
    id: &'static str,
    title: &'static str,
    back: DVec3,
    up: DVec3,
    cell: [usize; 2],
}

const VIEWS: [View; 7] = [
    View {
        id: "front",
        title: "前视图",
        back: DVec3::Z,
        up: DVec3::Y,
        cell: [1, 1],
    },
    View {
        id: "back",
        title: "后视图",
        back: DVec3::NEG_Z,
        up: DVec3::Y,
        cell: [3, 1],
    },
    View {
        id: "left",
        title: "左视图",
        back: DVec3::NEG_X,
        up: DVec3::Y,
        cell: [0, 1],
    },
    View {
        id: "right",
        title: "右视图",
        back: DVec3::X,
        up: DVec3::Y,
        cell: [2, 1],
    },
    View {
        id: "top",
        title: "顶视图",
        back: DVec3::Y,
        up: DVec3::NEG_Z,
        cell: [1, 0],
    },
    View {
        id: "bottom",
        title: "底视图",
        back: DVec3::NEG_Y,
        up: DVec3::Z,
        cell: [1, 2],
    },
    View {
        id: "iso",
        title: "等轴测图",
        back: DVec3::ONE,
        up: DVec3::Y,
        cell: [2, 0],
    },
];

type Point = [i64; 2];
fn point(p: DVec2) -> Point {
    (p * (SCALE * 10000.)).round().as_i64vec2().to_array()
}

// 将共线、相接或部分重叠的可见段合并。采用输出网格的整数直线键，
// 例如窗扇叠在窗框上的短边不会在编辑器里变成两根重合的线。
fn merge(strokes: &mut Vec<[Point; 2]>) {
    let line = |[[a, b], [c, d]]: [Point; 2]| {
        let (x, y) = (c - a, d - b);
        let (mut m, mut n) = (x, y.abs());
        while n != 0 {
            (m, n) = (n, m % n);
        }
        let (x, y) = (x / m, y / m);
        (x, y, x * b - y * a)
    };
    strokes.sort_unstable_by_key(|&s| (line(s), s));
    strokes.dedup_by(|next, last| {
        if next[0] <= last[1] && line(*next) == line(*last) {
            last[1] = last[1].max(next[1]);
            true
        } else {
            false
        }
    });
}

// 三视图的投影轴应互相对齐。按包围盒给每行/列留位置，不为薄件预留立方体的空白。
struct Sheet {
    x: [u32; 4],
    y: [u32; 3],
    width: u32,
    height: u32,
}
impl Sheet {
    fn new(mesh: &Mesh) -> Self {
        let e = mesh.points.iter().fold(DVec3::ZERO, |e, p| e.max(p.abs())) * (2. * SCALE);
        let iso_w = (e.x + e.z) / 2f64.sqrt();
        let iso_h = (e.x + e.z + 2. * e.y) / 6f64.sqrt();
        fn cells<const N: usize>(sizes: [f64; N]) -> ([u32; N], u32) {
            let mut end = 0;
            let centers = sizes.map(|size| {
                let half = (size * 0.5).ceil() as u32 + 36;
                end += 2 * half;
                end - half
            });
            (centers, end)
        }
        let (x, width) = cells([e.z, e.x, e.z.max(iso_w), e.x]);
        let (y, height) = cells([e.z.max(iso_h), e.y, e.z]);
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

impl View {
    fn draw(&self, mesh: &Mesh, sheet: &Sheet, out: &mut impl Write) -> Result<usize> {
        let z = self.back.normalize();
        let x = self.up.cross(z).normalize();
        let down = x.cross(z);
        let points: Vec<_> = mesh
            .points
            .iter()
            .map(|p| DVec3::new(p.dot(x), p.dot(down), p.dot(z)))
            .collect();
        let mut depth = Occluders::new(&points, &mesh.faces);
        let mut strokes = Vec::new();
        for edge in &mesh.edges {
            if !edge.candidate(&points) {
                continue;
            }
            let [a, b] = edge.ends.map(|i| points[i as usize]);
            if (a - b).truncate().length_squared() <= EPS * EPS {
                continue;
            }
            depth.visible(a, b, |start, end| {
                let to_page = |t| point(a.lerp(b, t).truncate());
                let (p, q) = (to_page(start), to_page(end));
                if p != q {
                    strokes.push([p.min(q), p.max(q)]);
                }
            });
        }
        // 仅在输出精度下去重，不能提前舍入深度导致窄间隙消失。
        drop(depth);
        merge(&mut strokes);
        let [col, row] = self.cell;
        writeln!(
            out,
            r#"  <g id="{}" transform="translate({} {})"><title>{}</title>"#,
            self.id, sheet.x[col], sheet.y[row], self.title
        )?;
        for &[[a, b], [c, d]] in &strokes {
            let [x, y, u, v] = [a, b, c, d].map(|i| i as f64 / 10000.);
            writeln!(out, r#"    <path d="M{x:.4} {y:.4} L{u:.4} {v:.4}"/>"#)?;
        }
        writeln!(out, "  </g>")?;
        Ok(strokes.len())
    }
}

impl super::Outlines {
    /// 独立导出，不要求启用屏幕描边或创建设备。临时稿与最终文件位于同一目录。
    pub fn export_svg<'a>(
        &self,
        path: &Path,
        parts: impl IntoIterator<Item = Part<'a>>,
        angle: f32,
    ) -> Result<Report> {
        ensure!(
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("svg")),
            "请使用 .svg 文件名"
        );
        ensure!((0.0..=90.0).contains(&angle), "折角应在 0 到 90 度之间");
        ensure!(!path.try_exists()?, "文件已存在，请使用新文件名");
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir).context("无法在目标目录建立矢量稿")?;
        let mesh = Mesh::build(parts, angle as f64)?;
        let mut out = BufWriter::new(tmp.as_file_mut());
        let sheet = Sheet::new(&mesh);
        writeln!(
            out,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}" fill="none" stroke="#171b24" stroke-width="1.5" stroke-linecap="round">"##,
            sheet.width, sheet.height
        )?;
        let mut segments = 0;
        for view in VIEWS {
            segments += view.draw(&mesh, &sheet, &mut out)?;
        }
        ensure!(segments > 0, "未找到可见线段");
        writeln!(out, "</svg>")?;
        out.flush()?;
        drop(out);
        tmp.persist_noclobber(path)
            .map_err(|e| e.error)
            .context("请检查目录权限或换用新文件名")?;
        Ok(Report {
            triangles: mesh.faces.len(),
            segments,
        })
    }
}
