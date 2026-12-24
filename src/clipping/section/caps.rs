//! 可重建的截面快照。只枚举有绑定的框面和宿主，不扫描整场，也不创建新的场景节点。
use super::{Face, Frame, Geometry, Node, Point, Region, RegionId, Section, Visibility};
use crate::{scene::Primitive, texture::Texture, transforms::drawings};
use anyhow::{Context, Result, ensure};
use bevy_ecs::world::World;
use glam::{DVec2, Mat4};
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};
use std::{collections::BTreeMap, sync::Arc};

mod paint;

// 缓存随裁剪快照释放。相机绕转、UI 重绘不再切模型或重新解码纹理；
// 框移动/过滤更改有新快照，宿主变换、停放及图案撤销则逐个核实绑定。
#[derive(Default)]
pub(crate) struct Cache {
    source: Option<Source>,
    caps: Caps,
}

struct Source {
    world: bevy_ecs::world::WorldId,
    layers: Vec<(
        bevy_ecs::entity::Entity,
        Arc<[drawings::Binding<bevy_ecs::entity::Entity>]>,
    )>,
    materials: BTreeMap<usize, Option<rayweft_material_api::Recipe>>,
    hosts: BTreeMap<bevy_ecs::entity::Entity, Option<(Mat4, Geometry)>>,
}

impl Source {
    fn new(world: &World, scope: &Visibility) -> Self {
        let mut layers = Vec::new();
        let mut hosts = BTreeMap::new();
        let mut materials = BTreeMap::new();
        for &id in scope.1.iter() {
            let Some(layer) = drawings::snapshot(world, id) else {
                continue;
            };
            for b in layer.iter() {
                if let Some(id) = b.pattern.material_slot() {
                    materials
                        .entry(id)
                        .or_insert_with(|| crate::materials::effective(world, id).ok().cloned());
                }
                hosts.entry(b.host).or_insert_with(|| {
                    Some((
                        world.get::<Node>(b.host)?.global,
                        world.get::<Geometry>(b.host)?.clone(),
                    ))
                });
            }
            layers.push((id, layer.clone()));
        }
        Self {
            world: world.id(),
            layers,
            materials,
            hosts,
        }
    }

    fn materials_current(&self, world: &World) -> bool {
        self.materials.iter().all(|(&slot, old)| {
            match (old, crate::materials::effective(world, slot)) {
                (Some(a), Ok(b)) => crate::materials::same(a, b),
                (None, Err(_)) => true,
                _ => false,
            }
        })
    }

    fn geometry_current(&self, world: &World, scope: &Visibility) -> bool {
        self.world == world.id()
            && self.layers.len() == scope.1.len()
            && self.layers.iter().all(|(id, old)| {
                drawings::snapshot(world, *id).is_some_and(|now| Arc::ptr_eq(now, old))
            })
            && self.hosts.iter().all(|(&id, before)| {
                match (world.get::<Node>(id).zip(world.get::<Geometry>(id)), before) {
                    (None, None) => true,
                    (Some((node, g)), Some((matrix, old))) => {
                        node.global == *matrix && Arc::ptr_eq(&g.0, &old.0)
                    }
                    _ => false,
                }
            })
    }
}

impl Visibility {
    pub fn caps(&self, world: &World) -> Result<Caps> {
        if self.1.is_empty() {
            return Ok(Caps::default());
        }
        let mut cache = self
            .2
            .lock()
            .map_err(|_| anyhow::anyhow!("截面缓存不可用"))?;
        if let Some(source) = cache
            .source
            .as_ref()
            .filter(|s| s.geometry_current(world, self))
        {
            if source.materials_current(world) {
                return Ok(cache.caps.clone());
            }
            if let Some(caps) = cache.caps.retint(world)? {
                cache.caps = caps;
                cache.source = Some(Source::new(world, self));
                return Ok(cache.caps.clone());
            }
        }
        let source = Source::new(world, self);
        let caps = Caps::evaluate(world, Some(self))?;
        *cache = Cache {
            source: Some(source),
            caps,
        };
        Ok(cache.caps.clone())
    }
}

/// 顶点使用面内米制坐标，实例矩阵给出切面的世界位置和朝向。
/// 这样小尺寸截面不会因为场景平移很远就在上传顶点时损失精度。
#[derive(Clone)]
pub struct Cap {
    pub frame: Frame,
    pub region: RegionId,
    pub transform: Mat4,
    pub geometry: Geometry,
    pub albedo: Option<Texture>,
    pub generated: rayweft_material_api::generation::Generated,
}

#[derive(Clone, Default)]
pub struct Caps(pub Arc<[Cap]>);

impl PartialEq for Caps {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || (self.0.is_empty() && other.0.is_empty())
    }
}

impl Caps {
    /// 只改材质时不再求交和三角化。只有米制映射改变才重新生成顶点 UV。
    fn retint(&self, world: &World) -> Result<Option<Self>> {
        let mut next = self.0.to_vec();
        for cap in &mut next {
            let Some(slot) = cap.geometry.0[0].material else {
                continue;
            };
            let input = crate::materials::effective(world, slot)?;
            let old = cap.generated.mapping;
            let generated = paint::scene_material(input, old.origin_m);
            if generated.mapping != old {
                return Ok(None);
            }
            cap.albedo = generated.recipe.maps[0].clone().map(|pixels| Texture {
                pixels,
                blocks: None,
            });
            cap.generated = generated;
        }
        Ok(Some(Self(next.into())))
    }

    pub fn evaluate(world: &World, visibility: Option<&Visibility>) -> Result<Self> {
        let Some(scope) = visibility else {
            return Ok(Self::default());
        };
        let mut output = Vec::new();
        let mut paint = paint::Painter::new(world);
        for (volume, placed) in scope.boxes().iter().enumerate() {
            let Some(owner) = scope.owner(volume) else {
                continue;
            };
            let bindings = drawings::bindings(world, owner);
            if bindings.is_empty() {
                continue;
            }
            let (lo, hi) = placed.shape.bounds();
            // 同一宿主可能有多个落点；每个框面只求交一次。关闭的面、被删节点和
            // 被过滤的实例保持休眠，重新启用后沿原局部锚点恢复。
            let mut faces = BTreeMap::new();
            for b in bindings {
                if (if b.upper { hi } else { lo })[b.axis].is_none() || !placed.applies(b.host) {
                    continue;
                }
                if let (Some(n), Some(g)) =
                    (world.get::<Node>(b.host), world.get::<Geometry>(b.host))
                {
                    faces
                        .entry((b.axis, b.upper))
                        .or_insert_with(BTreeMap::new)
                        .insert(b.host, (b.host, n.global, g, None));
                }
            }
            for ((axis, upper), rows) in faces {
                let frame = Frame::new(
                    scope,
                    Face {
                        volume,
                        axis,
                        upper,
                    },
                )?;
                let mut cut = Section::cut(scope, frame, rows.into_values())?;
                cut.resolve(world);
                for part in &cut.instances {
                    for (index, region) in part.regions.iter().enumerate() {
                        let id = RegionId {
                            entity: part.entity,
                            index,
                        };
                        let Some(fill) = cut.fills.get(&id).filter(|f| !f.conflict) else {
                            continue;
                        };
                        output.push(Cap::build(frame, id, region, &mut paint, fill)?);
                    }
                }
            }
        }
        Ok(Self(output.into()))
    }
}

impl Cap {
    fn build(
        frame: Frame,
        region: RegionId,
        rings: &Region,
        paint: &mut paint::Painter,
        fill: &super::binding::Resolved,
    ) -> Result<Self> {
        let (points, indices) = triangulate(rings)?;
        let origin = DVec2::from(points[0]);
        let transform = Mat4::from_cols(
            frame.u.as_vec3().extend(0.),
            frame.v.as_vec3().extend(0.),
            frame.outward.as_vec3().extend(0.),
            frame.world(points[0]).as_vec3().extend(1.),
        );
        let positions: Vec<_> = points
            .iter()
            .map(|&p| (DVec2::from(p) - origin).as_vec2().extend(0.).to_array())
            .collect();
        ensure!(
            transform.is_finite() && positions.iter().flatten().all(|v| v.is_finite()),
            "截面超出三维坐标范围"
        );
        let surface = paint.surface(rings, fill, &points)?;
        let mesh = Primitive {
            normals: vec![[0., 0., 1.]; points.len()],
            uv: surface.uv,
            positions,
            indices,
            material: surface.material,
            image: None,
            // 派生网格只携带拓扑和映射；底色和通道从冻结的材质读取。
            color: [1.; 4],
        };
        Ok(Self {
            frame,
            region,
            transform,
            geometry: Geometry(Arc::new([mesh])),
            albedo: surface.generated.recipe.maps[0]
                .clone()
                .map(|pixels| Texture {
                    pixels,
                    blocks: None,
                }),
            generated: surface.generated,
        })
    }
}

/// 约束 Delaunay 先保留内外环边，再从凸包外侧传播奇偶性。只跨环边翻转；
/// 无需逐三角形做浮点中心点检测，凹口、多孔和窄缝也不会被扇形补平。
pub(super) fn triangulate(region: &Region) -> Result<(Vec<Point>, Vec<u32>)> {
    let mut vertices = Vec::new();
    let mut edges = Vec::new();
    for ring in region {
        ensure!(ring.len() >= 3, "截面环缺少顶点");
        let base = vertices.len();
        for (i, &[x, y]) in ring.iter().enumerate() {
            vertices.push(Point2::new(x, y));
            edges.push([base + i, base + (i + 1) % ring.len()]);
        }
    }
    let mut conflict = false;
    let mesh = ConstrainedDelaunayTriangulation::<_>::try_bulk_load_cdt(vertices, edges, |_| {
        conflict = true
    })
    .context("截面约束三角剖分失败")?;
    ensure!(!conflict, "截面轮廓边相交，无法生成封口");
    let points: Vec<_> = mesh
        .vertices()
        .map(|v| {
            let p = v.position();
            [p.x, p.y]
        })
        .collect();
    u32::try_from(points.len()).context("截面顶点过多")?;
    let mut parity = vec![None; mesh.num_all_faces()];
    parity[mesh.outer_face().index()] = Some(false);
    let mut pending: Vec<_> = mesh
        .convex_hull()
        .map(|e| (e.rev().face(), e.is_constraint_edge()))
        .collect();
    let mut indices = Vec::new();
    while let Some((face, inside)) = pending.pop() {
        if let Some(known) = parity[face.index()] {
            ensure!(known == inside, "截面环的内外关系不一致");
            continue;
        }
        parity[face.index()] = Some(inside);
        let triangle = face.as_inner().context("截面外域未标记")?;
        if inside {
            indices.extend(triangle.vertices().map(|v| v.index() as u32));
        }
        pending.extend(
            triangle
                .adjacent_edges()
                .map(|e| (e.rev().face(), inside ^ e.is_constraint_edge())),
        );
    }
    ensure!(!indices.is_empty(), "截面实区没有可绘制的三角形");
    Ok((points, indices))
}
