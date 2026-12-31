//! 外链的静态模型在 ThreeRT 生成共享 BLAS 前处理一次，不复制整个模型库，也不改源资产。
use super::{
    Recipe, SurfaceId,
    displacement::{Height, Key, MAX_GEOMETRY_TRIANGLES, MAX_REFINE, height_at},
};
use anyhow::{Result, ensure};
use glam::{Quat, Vec2, Vec3};
use std::{collections::HashMap, sync::Arc};
use threert_render::{skin::ModelTri, world::World};

#[derive(Default)]
pub(super) struct State {
    active: HashMap<String, HashMap<usize, Key>>,
    budget: usize,
}

impl State {
    pub(super) fn sync<'a>(
        &mut self,
        world: &mut World,
        entries: impl IntoIterator<Item = (&'a SurfaceId, &'a Recipe)>,
        budget: usize,
    ) -> Result<bool> {
        let mut models: HashMap<String, HashMap<usize, Height>> = HashMap::new();
        for (surface, recipe) in entries {
            let SurfaceId::Model(key, slot) = surface else {
                continue;
            };
            if recipe.settings.height <= 0. {
                continue;
            }
            let h = Height::of(recipe);
            if h.off() {
                continue;
            }
            models.entry(key.clone()).or_default().insert(*slot, h);
        }
        if models.is_empty() {
            if self.active.is_empty() {
                return Ok(false);
            }
            self.active.clear();
            world.set_model_geometry_edit(None);
            return Ok(true);
        }
        let active = models
            .iter()
            .map(|(key, slots)| {
                (
                    key.clone(),
                    slots.iter().map(|(&slot, h)| (slot, h.key())).collect(),
                )
            })
            .collect();
        if self.active == active && self.budget == budget {
            return Ok(false);
        }
        // 闭包保留贴图的 Arc，活动键的指针在替换前不可能被新图复用。
        world.set_model_geometry_edit(Some(Arc::new(move |key, tris, used| {
            if let Some(slots) = models.get(key) {
                edit(tris, slots, used, budget)?;
            }
            Ok(())
        })));
        self.active = active;
        self.budget = budget;
        Ok(true)
    }
}

fn edit(
    tris: &mut Vec<ModelTri>,
    slots: &HashMap<usize, Height>,
    used: &mut usize,
    budget: usize,
) -> Result<()> {
    let lookup = |t: &ModelTri| slots.get(&t.material.unwrap_or(usize::MAX));
    let mut count = 0usize;
    let mut size = tris.len();
    for h in tris.iter().filter_map(lookup) {
        let pieces = 1usize << (2 * h.refine.min(MAX_REFINE));
        count = count.saturating_add(pieces);
        size = size.saturating_add(pieces - 1);
    }
    if count == 0 {
        return Ok(());
    }
    let limit = MAX_GEOMETRY_TRIANGLES.min(budget.saturating_sub(*used));
    ensure!(
        count <= limit,
        "本模型要置换 {count} 个三角面，当前预算 {limit}，请降低细分级别"
    );
    // 保留原有三角形顺序和材质槽。未参与置换的面直接复制，保留自带切线。
    let mut out = Vec::new();
    out.try_reserve_exact(size)?;
    for tri in tris.iter() {
        if let Some(height) = lookup(tri) {
            subdivide(tri, height, &mut out);
        } else {
            out.push(*tri);
        }
    }
    debug_assert_eq!(out.len(), size);
    *used += count;
    *tris = out;
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Vertex {
    p: Vec3,
    n: Vec3,
    uv: Vec2,
}

fn face(p: [Vec3; 3]) -> Vec3 {
    (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero()
}

fn subdivide(t: &ModelTri, h: &Height, out: &mut Vec<ModelTri>) {
    const SIDE: usize = (1 << MAX_REFINE) + 1;
    let n = 1usize << h.refine.min(MAX_REFINE);
    let mut vertices = [[Vertex::default(); SIDE]; SIDE];
    let original = face(t.p);
    for (y, row) in vertices.iter_mut().enumerate().take(n + 1) {
        for (x, v) in row.iter_mut().enumerate().take(n + 1 - y) {
            let [a, b, c] = [(n - x - y) as f32, x as f32, y as f32].map(|k| k / n as f32);
            v.uv = t.uv[0] * a + t.uv[1] * b + t.uv[2] * c;
            v.n = (t.n[0] * a + t.n[1] * b + t.n[2] * c)
                .try_normalize()
                .unwrap_or(original);
            let delta = (height_at(h, v.uv.to_array()) - 0.5) * h.amplitude;
            v.p = t.p[0] * a + t.p[1] * b + t.p[2] * c + v.n * delta;
        }
    }
    let mut emit = |v: [Vertex; 3]| {
        let p = v.map(|v| v.p);
        let normal = face(p);
        let rotation = if original != Vec3::ZERO && normal != Vec3::ZERO {
            Quat::from_rotation_arc(original, normal)
        } else {
            Quat::IDENTITY
        };
        // 按新面斜率旋转原平滑法线；引擎由新位置与 UV 求切线基。
        out.push(ModelTri {
            p,
            n: v.map(|v| rotation * v.n),
            uv: v.map(|v| v.uv),
            tangent: None,
            material: t.material,
        });
    };
    for y in 0..n {
        let (a, b) = (&vertices[y], &vertices[y + 1]);
        for x in 0..n - y {
            emit([a[x], a[x + 1], b[x]]);
            if x + y + 1 < n {
                emit([a[x + 1], b[x + 1], b[x]]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle(slot: usize) -> ModelTri {
        ModelTri {
            p: [Vec3::ZERO, Vec3::X, Vec3::Y],
            n: [Vec3::Z; 3],
            uv: [Vec2::ZERO, Vec2::X, Vec2::Y],
            tangent: None,
            material: Some(slot),
        }
    }

    #[test]
    fn static_model_displaces_only_the_selected_slot_and_counts_shared_meshes() {
        let mut height = Height::of(&Recipe::default());
        height.base = [1.; 4];
        height.amplitude = 0.2;
        height.refine = 2;
        let slots = HashMap::from([(5, height)]);
        let mut tris = vec![triangle(2), triangle(5)];
        let mut used = 6;
        assert!(edit(&mut tris, &slots, &mut used, 21).is_err());
        assert_eq!(tris, [triangle(2), triangle(5)]);
        edit(&mut tris, &slots, &mut used, 22).unwrap();
        assert_eq!((tris.len(), used), (17, 22));
        assert_eq!(tris[0], triangle(2));
        for t in &tris[1..] {
            assert_eq!(t.material, Some(5));
            assert!(face(t.p).dot(Vec3::Z) > 0.999);
            assert!(t.p.iter().all(|p| (p.z - 0.1).abs() < 1e-5));
        }
    }

    #[test]
    fn changing_other_factors_does_not_invalidate_model_geometry() {
        let mut state = State::default();
        let mut world = World::default();
        let surface = SurfaceId::Model("room".into(), 5);
        let mut recipe = Recipe::default();
        recipe.settings.height = 0.01;
        assert!(state.sync(&mut world, [(&surface, &recipe)], 500).unwrap());
        world.changes.structural = false;
        recipe.settings.rough = 0.4;
        assert!(!state.sync(&mut world, [(&surface, &recipe)], 500).unwrap());
        assert!(!world.changes.structural);
        assert!(state.sync(&mut world, [], 500).unwrap());
        assert!(world.changes.structural);
    }
}
