//! 真实剖切只生成本次离线任务的渲染快照。源文档、材质号、未变实例的 Arc 均不改。
//! 必须在创建光追世界之前完成，让加速结构、发光面积与光照缓存从同一份几何开始。
use super::{Geometry, Snapshot};
use crate::{
    clipping::{
        Visibility,
        slice::{Slice, Slicer},
    },
    scene::Primitive,
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::world::World;
use glam::{DVec2, DVec3, Vec2, Vec3};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use threert_render::skin::{FaceSelection, MeshChoice, MeshViews};

/// 按实例计数。碎片数是跨面三角形裁后生成的三角形数，不含整面保留项。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct SliceStats {
    pub removed_instances: usize,
    pub changed_instances: usize,
    pub removed_triangles: usize,
    pub cut_triangles: usize,
    pub fragments: usize,
    /// 普通非薄壁透射出现切口的实例数。只提示，不伪造物理封口。
    pub open_transmission_instances: usize,
}

impl Snapshot {
    /// 输入必须是当前导入文档、应用了显式表面覆盖的原始快照。不会复用上次任务的切面。
    pub fn physical_slice(
        &self,
        world: &World,
        clips: &Visibility,
        stop: &AtomicBool,
    ) -> Result<(Self, SliceStats)> {
        ensure!(
            self.bindings.world == world.id(),
            "真实裁剪和网格来自不同文档"
        );
        let recipes = crate::materials::freeze(world, Some(self))?;
        let (mut next, stats) = self.slice_frozen(clips, &recipes, stop)?;
        if stats.removed_instances != 0 {
            next.bindings.ancestors = Arc::new(super::ancestors(
                world,
                next.bindings.objects.keys().copied(),
            ));
        }
        Ok((next, stats))
    }

    /// 排队后只依赖冻结输入，不在工作线程读取 ECS。
    pub(crate) fn slice_frozen(
        &self,
        clips: &Visibility,
        recipes: &crate::materials::Recipes,
        stop: &AtomicBool,
    ) -> Result<(Self, SliceStats)> {
        ensure!(!stop.load(Ordering::Relaxed), "已取消");
        let mut stats = SliceStats::default();
        if clips.is_empty() {
            return Ok((self.clone(), stats));
        }
        // 配方覆盖的是建场后的表面。原生显式标定只在没有后续编辑时直接生效。
        let solid: HashSet<_> = self
            .surfaces
            .iter()
            .filter(|(id, _)| !recipes.contains_key(id))
            .chain(recipes.iter().map(|(id, recipe)| (id, &recipe.settings)))
            .filter_map(|(&id, s)| (s.transmission > 0. && !s.thin).then_some(id))
            .chain(
                self.libraries
                    .0
                    .iter()
                    .flat_map(|lib| lib.solid_materials())
                    .filter(|id| !recipes.contains_key(id)),
            )
            .collect();
        // 按原槽顺序输出；遍历散列表会改变同一场景的发光三角形排序。
        let mut ids = vec![bevy_ecs::entity::Entity::PLACEHOLDER; self.instances.len()];
        for (&id, &slot) in self.bindings.objects.iter() {
            ids[slot] = id;
        }
        let mut views = HashMap::<usize, MeshViews>::new();
        let mut instances = Vec::with_capacity(ids.len());
        let mut objects = HashMap::with_capacity(ids.len());
        for (id, (mesh, matrix, name, source)) in ids.into_iter().zip(self.instances.iter()) {
            ensure!(!stop.load(Ordering::Relaxed), "已取消");
            let mut slicer = clips.slicer(id, *matrix)?;
            let reason = || format!("真实裁剪实例「{name}」");
            let mut source = *source;
            let shape = if slicer.unrestricted() {
                Some(mesh.clone())
            } else if let Some(reference) = &mut source {
                // Geometry 只保留文档预览源。建场和材质引用都以此次 MeshRef 为准。
                let lib = self
                    .libraries
                    .0
                    .get(reference.library)
                    .context("实例网格库越界")?;
                let view = match views.entry(reference.library) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(lib.model()?.mesh_views()?)
                    }
                };
                let choice = external(
                    lib,
                    view,
                    reference.mesh,
                    &mut slicer,
                    &solid,
                    &mut stats,
                    stop,
                )
                .with_context(reason)?;
                match choice {
                    MeshChoice::Original => Some(mesh.clone()),
                    MeshChoice::Empty => None,
                    MeshChoice::Derived {
                        mesh: index,
                        fragments,
                    } => {
                        stats.changed_instances += 1;
                        stats.fragments += fragments;
                        reference.mesh = index;
                        Some(mesh.clone())
                    }
                }
            } else {
                derive(mesh, &mut slicer, &solid, &mut stats, stop).with_context(reason)?
            };
            let Some(shape) = shape else {
                stats.removed_instances += 1;
                continue;
            };
            objects.insert(id, instances.len());
            instances.push((shape, *matrix, name.clone(), source));
        }
        ensure!(!stop.load(Ordering::Relaxed), "已取消");
        // 几何可以全部离开保留区；相机、环境和显式灯光仍属于本次任务。
        let mut next = self.clone();
        for (index, view) in views {
            if !view.is_empty() {
                next.libraries.0[index] = Arc::new(self.libraries.0[index].derived(view)?);
            }
        }
        if stats.removed_instances != 0 || stats.changed_instances != 0 {
            next.instances = instances.into();
            next.bindings.objects = Arc::new(objects);
            // 只读摄影不暴露空组；同步调用方另按当前树恢复精确祖先表。
            if stats.removed_instances != 0 {
                next.bindings.ancestors = Default::default();
            }
        }
        Ok((next, stats))
    }
}

/// 只向引擎提交切分决定。预览网格可能使用另一套 UV，或根本不带法线和切线。
fn external(
    lib: &crate::mesh_library::Library,
    view: &mut MeshViews,
    mesh: usize,
    slicer: &mut Slicer,
    solid: &HashSet<usize>,
    stats: &mut SliceStats,
    stop: &AtomicBool,
) -> Result<MeshChoice> {
    let mut cuts = TransmissionCuts::default();
    let mut visited = 0usize;
    let choice = view.select(mesh, |slot, xyz| {
        if visited.is_multiple_of(4096) {
            ensure!(!stop.load(Ordering::Relaxed), "已取消");
        }
        visited += 1;
        let points = xyz.map(|p| p.to_array());
        let boundary = !solid.is_empty() && solid.contains(&lib.material(slot));
        let selection = match slicer.triangle(points) {
            Slice::Inside => FaceSelection::Keep,
            Slice::Outside => {
                stats.removed_triangles += 1;
                FaceSelection::Remove
            }
            Slice::Cut(poly) => {
                cuts.opened |= boundary;
                stats.cut_triangles += 1;
                FaceSelection::Cut(poly.iter().map(|p| p.weights).collect())
            }
        };
        if boundary && !cuts.opened {
            cuts.record(points, matches!(selection, FaceSelection::Keep), slicer);
        }
        Ok(selection)
    })?;
    stats.open_transmission_instances += usize::from(cuts.opened && choice != MeshChoice::Empty);
    Ok(choice)
}

/// 普通非薄壁透射不等同于显式内部介质。只标记实际跨面或沿公共边断开的表面，
/// 不用同一实例里有保留和移除两种三角形来推断破壳，也不改变原本的材质模型。
#[derive(Default)]
struct TransmissionCuts {
    opened: bool,
    // 法线或 UV 接缝两侧常有不同顶点号。只存恰好落在切面上的原边，以位置判等。
    sides: HashMap<[[u32; 3]; 2], bool>,
}

impl TransmissionCuts {
    fn record(&mut self, points: [[f32; 3]; 3], kept: bool, slicer: &Slicer) {
        for [a, b] in slicer.boundary_edges(points) {
            let mut edge = [a, b].map(|p| p.map(|x| if x == 0. { 0 } else { x.to_bits() }));
            if edge[0] == edge[1] {
                continue;
            }
            edge.sort_unstable();
            if *self.sides.entry(edge).or_insert(kept) != kept {
                self.opened = true;
                return;
            }
        }
    }
}

fn derive(
    mesh: &Geometry,
    slicer: &mut Slicer,
    solid: &HashSet<usize>,
    stats: &mut SliceStats,
    stop: &AtomicBool,
) -> Result<Option<Geometry>> {
    // 第一处实际变化之前不复制任何顶点；全裁掉的图元不向 ThreeRT 提交空组。
    let mut changed: Option<Vec<Primitive>> = None;
    let mut cuts = TransmissionCuts::default();
    for (index, src) in mesh.0.iter().enumerate() {
        let boundary = src.material.is_some_and(|id| solid.contains(&id));
        let mut out: Option<Builder> = None;
        for (i, &tri) in src.indices.as_chunks::<3>().0.iter().enumerate() {
            if i % 4096 == 0 {
                ensure!(!stop.load(Ordering::Relaxed), "已取消");
            }
            let points = tri.map(|j| src.positions[j as usize]);
            let slice = slicer.triangle(points);
            // 先消费借用多边形，再检查公共边；不为未裁的普通网格额外建表。
            let kept = matches!(slice, Slice::Inside);
            if kept && out.is_none() {
                if boundary && !cuts.opened {
                    cuts.record(points, true, slicer);
                }
                continue;
            }
            if out.is_none() {
                let mut b = Builder::new(src);
                for &j in &src.indices[..i * 3] {
                    b.original(src, j)?;
                }
                out = Some(b);
            }
            let b = out.as_mut().unwrap();
            match slice {
                Slice::Inside => {
                    for j in tri {
                        b.original(src, j)?;
                    }
                }
                Slice::Outside => stats.removed_triangles += 1,
                Slice::Cut(poly) => {
                    cuts.opened |= boundary;
                    let start = b.part.indices.len();
                    b.polygon(src, tri, poly)?;
                    stats.cut_triangles += 1;
                    stats.fragments += (b.part.indices.len() - start) / 3;
                }
            }
            if boundary && !cuts.opened {
                cuts.record(points, kept, slicer);
            }
        }
        if let Some(b) = out {
            let parts = changed.get_or_insert_with(|| mesh.0[..index].to_vec());
            if !b.part.indices.is_empty() {
                parts.push(b.part);
            }
        } else if let Some(parts) = &mut changed {
            parts.push(src.clone());
        }
    }
    stats.open_transmission_instances += usize::from(cuts.opened);
    match changed {
        None => Ok(Some(mesh.clone())),
        Some(parts) if parts.is_empty() => Ok(None),
        Some(parts) => {
            stats.changed_instances += 1;
            Ok(Some(Geometry(parts.into())))
        }
    }
}

struct Builder {
    part: Primitive,
    // 全去时不建表；只引用少数原顶点时也不按原网格大小分配。
    originals: HashMap<u32, u32>,
}

impl Builder {
    fn new(src: &Primitive) -> Self {
        Self {
            part: Primitive {
                positions: vec![],
                normals: vec![],
                uv: vec![],
                indices: vec![],
                material: src.material,
                color: src.color,
                image: src.image,
            },
            originals: HashMap::new(),
        }
    }

    fn original(&mut self, src: &Primitive, id: u32) -> Result<()> {
        let slot = match self.originals.entry(id) {
            std::collections::hash_map::Entry::Occupied(e) => *e.get(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let i = id as usize;
                let next = self.part.positions.len().try_into()?;
                self.part.positions.push(src.positions[i]);
                self.part.normals.push(src.normals[i]);
                self.part.uv.push(src.uv[i]);
                *e.insert(next)
            }
        };
        self.part.indices.push(slot);
        Ok(())
    }

    fn polygon(
        &mut self,
        src: &Primitive,
        tri: [u32; 3],
        poly: &[crate::clipping::slice::Corner],
    ) -> Result<()> {
        let start = self.part.positions.len();
        let [a, b, c] = tri.map(|j| j as usize);
        let xyz = |values: &[[f32; 3]], w: DVec3| -> DVec3 {
            Vec3::from(values[a]).as_dvec3() * w.x
                + Vec3::from(values[b]).as_dvec3() * w.y
                + Vec3::from(values[c]).as_dvec3() * w.z
        };
        let [s, t, u] = [a, b, c].map(|j| Vec2::from(src.uv[j]).as_dvec2());
        for p in poly {
            let w = p.weights;
            let uv: DVec2 = s * w.x + t * w.y + u * w.z;
            self.part
                .positions
                .push(xyz(&src.positions, w).as_vec3().to_array());
            self.part.normals.push(
                xyz(&src.normals, w)
                    .normalize_or_zero()
                    .as_vec3()
                    .to_array(),
            );
            self.part.uv.push(uv.as_vec2().to_array());
        }
        // 保持原有绕序。回到 GPU 的 f32 后极薄的片段可能塌成一条线，不能登记为灯。
        let v = &self.part.positions[start..];
        let at = |i: usize| Vec3::from(v[i]).as_dvec3();
        for i in 1..poly.len() - 1 {
            if (at(i) - at(0)).cross(at(i + 1) - at(0)) != DVec3::ZERO {
                self.part.indices.extend([
                    u32::try_from(start)?,
                    u32::try_from(start + i)?,
                    u32::try_from(start + i + 1)?,
                ]);
            }
        }
        Ok(())
    }
}
