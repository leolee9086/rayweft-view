//! Cordis 提供拾取服务；共享网格的局部包围盒缓存在文档中，移动实例只改变逆射线。
use crate::{
    camera::Orbit,
    scene::{Geometry, Node, Primitive},
};
use bevy_ecs::prelude::{Entity, Resource, World};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use glam::Vec3;
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Weak},
};
pub struct PickingPlugin;
pub struct Picking;
impl Service for Picking {
    const NAME: &'static str = "rayweft/scene/picking";
}
impl Plugin for PickingPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _service = ctx.provide(Arc::new(Picking))?;
        Ok(())
    }
}
pub struct Hit {
    pub entity: Entity,
    pub material: Option<usize>,
    pub position: Vec3,
    /// 几何面法线朝向射线起点，供拖放时选择贴合面。
    pub normal: Vec3,
    pub distance: f32,
}
#[derive(Default, Resource)]
struct Bounds(HashMap<usize, (Weak<[Primitive]>, Vec3, Vec3)>);
impl Bounds {
    fn overlaps(&mut self, g: &Geometry, o: Vec3, d: Vec3, best: f32) -> bool {
        let (_, min, max) = self.0.entry(g.0.as_ptr() as usize).or_insert_with(|| {
            let mut lo = Vec3::splat(f32::INFINITY);
            let mut hi = -lo;
            for p in g.0.iter().flat_map(|p| &p.positions) {
                let v = Vec3::from(*p);
                lo = lo.min(v);
                hi = hi.max(v);
            }
            (Arc::downgrade(&g.0), lo, hi)
        });
        let mut near = 0f32;
        let mut far = best;
        for i in 0..3 {
            if d[i] == 0. {
                if o[i] < min[i] || o[i] > max[i] {
                    return false;
                }
                continue;
            }
            let a = (min[i] - o[i]) / d[i];
            let b = (max[i] - o[i]) / d[i];
            near = near.max(a.min(b));
            far = far.min(a.max(b));
            if near > far {
                return false;
            }
        }
        true
    }
}
impl Picking {
    /// 左上原点，物理像素坐标。直接使用镜头旋转，避免极小近裁面逆投影丢精度。
    pub fn pixel(
        &self,
        w: &mut World,
        cam: Orbit,
        [width, height]: [u32; 2],
        [x, y]: [f32; 2],
    ) -> anyhow::Result<Option<Hit>> {
        let dir = Self::direction(cam, [width, height], [x, y])?;
        Ok(self.ray(w, cam.eye(), dir))
    }
    pub fn direction(
        cam: Orbit,
        [width, height]: [u32; 2],
        [x, y]: [f32; 2],
    ) -> anyhow::Result<Vec3> {
        let (a, b) = (width as f32, height as f32);
        anyhow::ensure!(
            (0.0..a).contains(&x) && (0.0..b).contains(&y),
            "拾取点超出视口"
        );
        let k = (cam.vertical_fov().to_radians() * 0.5).tan() / b;
        Ok(cam.rotation() * Vec3::new((2. * x - a) * k, (b - 2. * y) * k, -1.).normalize())
    }
    pub fn ray(&self, world: &mut World, origin: Vec3, dir: Vec3) -> Option<Hit> {
        let dir = dir.try_normalize()?;
        world.init_resource::<Bounds>();
        world.resource_scope(|world, mut bounds: bevy_ecs::prelude::Mut<Bounds>| {
            bounds.0.retain(|_, (g, _, _)| g.strong_count() > 0);
            let mut best = f32::INFINITY;
            let mut hit = None;
            for (entity, n, g) in world.query::<(Entity, &Node, &Geometry)>().iter(world) {
                if n.global.determinant() == 0. {
                    continue;
                }
                let inv = n.global.inverse();
                let o = inv.transform_point3(origin);
                let d = inv.transform_vector3(dir);
                if !bounds.overlaps(g, o, d, best) {
                    continue;
                }
                for p in g.0.iter() {
                    let point = |i: u32| Vec3::from(p.positions[i as usize]);
                    for &[a, b, c] in p.indices.as_chunks::<3>().0 {
                        let a = point(a);
                        let ab = point(b) - a;
                        let ac = point(c) - a;
                        let h = d.cross(ac);
                        let det = ab.dot(h);
                        if det == 0. {
                            continue;
                        }
                        let s = o - a;
                        let u = s.dot(h) / det;
                        if !(0.0..=1.).contains(&u) {
                            continue;
                        }
                        let q = s.cross(ab);
                        let v = d.dot(q) / det;
                        if v < 0. || u + v > 1. {
                            continue;
                        }
                        let t = ac.dot(q) / det;
                        if t > 0. && t < best {
                            best = t;
                            // 用逆转置处理非均匀缩放，双面网格统一朝向观察者。
                            let mut normal = glam::Mat3::from_mat4(inv)
                                .transpose()
                                .mul_vec3(ab.cross(ac))
                                .normalize_or_zero();
                            if normal.dot(dir) > 0. {
                                normal = -normal;
                            }
                            hit = Some(Hit {
                                entity,
                                material: p.material,
                                distance: t,
                                normal,
                                position: origin + dir * t,
                            });
                        }
                    }
                }
            }
            hit
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;
    #[test]
    fn shared_mesh_nearest_and_move() -> anyhow::Result<()> {
        let mut w = World::new();
        let g = Geometry(
            vec![Primitive {
                positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
                indices: vec![0, 1, 2],
                material: Some(3),
                color: [1.; 4],
                image: None,
                normals: vec![],
                uv: vec![],
            }]
            .into(),
        );
        let mut spawn = |z, s| {
            let m = Mat4::from_scale_rotation_translation(
                Vec3::new(1., 1., s),
                glam::Quat::IDENTITY,
                Vec3::Z * z,
            );
            w.spawn((
                Node {
                    source_index: 0,
                    parent: None,
                    local: m,
                    global: m,
                },
                g.clone(),
            ))
            .id()
        };
        let far = spawn(-4., 50.);
        let near = spawn(-2., 0.1);
        let cam = Orbit::fit(-Vec3::ONE, Vec3::ONE, 1.).look_at(Vec3::ZERO, Vec3::NEG_Z)?;
        let center = |w: &mut World| {
            Picking
                .pixel(w, cam, [800, 600], [400., 300.])
                .unwrap()
                .unwrap()
        };
        let hit = center(&mut w);
        assert_eq!(hit.entity, near);
        assert_eq!(hit.material, Some(3));
        assert!(hit.position.abs_diff_eq(Vec3::NEG_Z * 2., 1e-5));
        assert!(hit.normal.abs_diff_eq(Vec3::Z, 1e-5));
        let back = Picking.ray(&mut w, Vec3::NEG_Z * 3., Vec3::Z).unwrap();
        assert_eq!(back.entity, near);
        assert!(back.normal.abs_diff_eq(Vec3::NEG_Z, 1e-5));
        w.get_mut::<Node>(near).unwrap().global.w_axis.x = 5.;
        assert_eq!(center(&mut w).entity, far);
        assert_eq!(w.resource::<Bounds>().0.len(), 1);
        assert!(Picking.pixel(&mut w, cam, [800, 600], [800., 0.]).is_err());
        Ok(())
    }
}
