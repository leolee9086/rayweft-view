//! 平面实区统一用奇偶填充。截面和三维曲面的参数域共享同一个约束剖分内核。
use anyhow::{Context, Result, ensure};
use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};
mod bridge;

#[derive(Clone, Copy, Debug)]
struct Vertex {
    xy: Point2<f64>,
    original: u32,
}

impl HasPosition for Vertex {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.xy
    }
}

/// 前面依次放不重复首点的轮廓，其余点是可选的曲面内部采样。
/// 返回输入索引而非顶点迭代顺序，使共边的三维坐标、法线和纹理不必按浮点数反查。
pub fn triangles(points: &[[f64; 2]], lengths: &[usize]) -> Result<Vec<u32>> {
    u32::try_from(points.len()).context("区域顶点过多")?;
    let vertices = points
        .iter()
        .enumerate()
        .map(|(i, &[x, y])| Vertex {
            xy: Point2::new(x, y),
            original: i as u32,
        })
        .collect();
    let mut edges = Vec::new();
    let mut base = 0;
    for &count in lengths {
        ensure!(count >= 3 && count <= points.len() - base, "环的顶点数无效");
        edges.extend((base..base + count - 1).map(|i| [i, i + 1]));
        edges.push([base + count - 1, base]);
        base += count;
    }
    let mut conflict = false;
    let mesh = ConstrainedDelaunayTriangulation::<_>::try_bulk_load_cdt(vertices, edges, |_| {
        conflict = true
    })
    .context("区域约束三角剖分失败")?;
    ensure!(!conflict, "区域轮廓边相交，无法三角化");
    let mut parity = vec![None; mesh.num_all_faces()];
    parity[mesh.outer_face().index()] = Some(false);
    let mut pending: Vec<_> = mesh
        .convex_hull()
        .map(|e| (e.rev().face(), e.is_constraint_edge()))
        .collect();
    let mut indices = Vec::new();
    while let Some((face, inside)) = pending.pop() {
        if let Some(known) = parity[face.index()] {
            ensure!(known == inside, "区域环的内外关系不一致");
            continue;
        }
        parity[face.index()] = Some(inside);
        let triangle = face.as_inner().context("区域外域未标记")?;
        if inside {
            indices.extend(triangle.vertices().map(|v| v.data().original));
        }
        pending.extend(
            triangle
                .adjacent_edges()
                .map(|e| (e.rev().face(), inside ^ e.is_constraint_edge())),
        );
    }
    ensure!(!indices.is_empty(), "区域实区没有可绘制的三角形");
    Ok(indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_on_both_sides_of_a_hole_keep_original_indices() -> Result<()> {
        let pts = [
            [0., 0.],
            [4., 0.],
            [4., 4.],
            [0., 4.],
            [1., 1.],
            [1., 3.],
            [3., 3.],
            [3., 1.],
            [0.5, 2.],
            [2., 2.],
            [5., 4.],
        ];
        let tris = triangles(&pts, &[4, 4])?;
        assert!(tris.contains(&8) && !tris.contains(&9) && !tris.contains(&10));
        let area = tris
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|i| pts[t[i] as usize]);
                let twice = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                assert!(twice > 0.);
                twice * 0.5
            })
            .sum::<f64>();
        assert_eq!(area, 12.);
        assert!(triangles(&pts, &[20]).is_err());
        Ok(())
    }
}
