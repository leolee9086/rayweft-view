//! Cordis 提供拾取服务；共享网格的局部包围盒缓存在文档中，移动实例只改变逆射线。
use crate::{
    camera::Orbit,
    clipping::{Interval, Visibility},
    scene::{Geometry, Node, bounds::Bounds},
};
use bevy_ecs::prelude::{Entity, World};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use glam::Vec3;
use std::{convert::Infallible, sync::Arc};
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
        Ok(self.camera_ray(w, cam, dir))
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
        self.ray_interval(world, origin, dir.try_normalize()?, 0.)
    }
    /// 和光追首段共用平面语义；局部空间变换后不再归一化，参数仍是眼点起算的米数。
    pub fn camera_ray(&self, world: &mut World, cam: Orbit, dir: Vec3) -> Option<Hit> {
        let dir = dir.try_normalize()?;
        self.ray_interval(world, cam.eye(), dir, cam.ray_min(dir)?)
    }
    fn ray_interval(&self, world: &mut World, origin: Vec3, dir: Vec3, min: f32) -> Option<Hit> {
        world.init_resource::<Bounds>();
        world.resource_scope(|world, mut bounds: bevy_ecs::prelude::Mut<Bounds>| {
            bounds.prune();
            let visibility = world.get_resource::<Visibility>().cloned();
            let mut query = world.query::<(Entity, &Node, &Geometry)>();
            let rows = query.iter(world).map(|(e, n, g)| (e, n.global, g));
            let front = Self::nearest(
                rows,
                &mut bounds,
                visibility.as_ref(),
                origin,
                dir,
                min,
                f32::INFINITY,
            );
            let Some(scope) = visibility else {
                return front;
            };
            match scope.caps(world) {
                Ok(caps) => Self::cap_hit(
                    &caps,
                    origin,
                    dir,
                    min,
                    front.as_ref().map_or(f32::INFINITY, |h| h.distance),
                )
                .or(front),
                Err(e) => {
                    eprintln!("无法拾取剖面：{e:#}");
                    None
                }
            }
        })
    }

    /// 封口与导入网格共用最近距离。与预览一样用双线性重复采样做透明测试，
    /// 不能让透明墙纸挡住后面的对象，也不能让穿过孔的射线选到方管。
    fn cap_hit(
        caps: &crate::clipping::section::Caps,
        origin: Vec3,
        dir: Vec3,
        min: f32,
        mut best: f32,
    ) -> Option<Hit> {
        let mut hit = None;
        for cap in caps.0.iter() {
            let settings = &cap.generated.recipe.settings;
            let opacity = settings.base[3];
            // 无贴图时采样值为 1；有贴图时它也是上界。等于截止值仍可命中。
            if opacity < settings.cutoff {
                continue;
            }
            let inv = cap.transform.inverse();
            let o = inv.transform_point3(origin);
            let d = inv.transform_vector3(dir);
            if d.z == 0. {
                continue;
            }
            let t = -o.z / d.z;
            if !(t > 0. && t >= min && t < best) {
                continue;
            }
            let q = (o + t * d).truncate();
            let p = &cap.geometry.0[0];
            for tri in p.indices.as_chunks::<3>().0 {
                let [a, b, c] = tri.map(|i| Vec3::from(p.positions[i as usize]).truncate());
                let ab = b - a;
                let ac = c - a;
                let det = ab.perp_dot(ac);
                if det == 0. {
                    continue;
                }
                let u = (q - a).perp_dot(ac) / det;
                let v = ab.perp_dot(q - a) / det;
                if u < 0. || v < 0. || u + v > 1. {
                    continue;
                }
                if settings.cutoff > 0.
                    && let Some(image) = &cap.albedo
                {
                    let [a, b, c] = tri.map(|i| glam::Vec2::from(p.uv[i as usize]));
                    let uv = a + (b - a) * u + (c - a) * v;
                    if opacity * sample_alpha(image.pixels(), uv) < settings.cutoff {
                        break;
                    }
                }
                best = t;
                hit = Some(Hit {
                    entity: cap.region.entity,
                    material: p.material,
                    distance: t,
                    normal: -d.z.signum() * cap.frame.outward.as_vec3(),
                    position: origin + dir * t,
                });
                break;
            }
        }
        hit
    }

    /// 后台截面拾取使用冻结的实例与过滤表，并把搜索上界收紧到候选切面。
    pub(crate) fn nearest<'a>(
        rows: impl Iterator<Item = (Entity, glam::Mat4, &'a Geometry)>,
        bounds: &mut Bounds,
        visibility: Option<&Visibility>,
        origin: Vec3,
        dir: Vec3,
        min: f32,
        mut best: f32,
    ) -> Option<Hit> {
        let mut hit = None;
        for (entity, global, g) in rows {
            if global.determinant() == 0. {
                continue;
            }
            let inv = global.inverse();
            let o = inv.transform_point3(origin);
            let d = inv.transform_vector3(dir);
            let mut range = Interval {
                start: min,
                end: best,
            };
            if let Some(vis) = visibility {
                let Some(clipped) = vis.interval(entity, origin, dir, range) else {
                    continue;
                };
                range = clipped;
            }
            if bounds
                .get(g)
                .is_none_or(|b| range.intersect_box(b.min, b.max, o, d).is_none())
            {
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
                    if t > 0. && t >= range.start && t <= range.end && t < best {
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
    }
}

fn sample_alpha(image: &image::RgbaImage, uv: glam::Vec2) -> f32 {
    let (w, h) = image.dimensions();
    let p = uv.rem_euclid(glam::Vec2::ONE) * glam::Vec2::new(w as f32, h as f32)
        - glam::Vec2::splat(0.5);
    let f = p - p.floor();
    let texel = |x: i32, y: i32| {
        let x = (p.x.floor() as i32 + x).rem_euclid(w as i32);
        let y = (p.y.floor() as i32 + y).rem_euclid(h as i32);
        f32::from(image[(x as u32, y as u32)][3])
    };
    let row = |y| texel(0, y) * (1. - f.x) + texel(1, y) * f.x;
    (row(0) * (1. - f.y) + row(1) * f.y) / 255.
}

#[cfg(test)]
#[path = "../tests/unit/picking.rs"]
mod tests;
