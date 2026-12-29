//! 当前范围的独立虚线框与范围外对象淡化。
//! 范围是进入路径最内层仍存活组合的后代，不是选区，也不是整棵树；根范围与直接模式不画。
//! 实例集只在文档、结构版本或范围根改变时重建；位姿变化只刷新失效的包围盒与遮罩。
//! 虚线框投影缓存的包围盒；淡化按可见面遮罩只盖住范围外对象，两者都只在呈现目标合成。
use super::{Raster, descendants};
use crate::{
    camera::Orbit,
    hierarchy::{SelectionMode, Trees},
    preview::{Mesh, Preview},
    scene::{
        Geometry, Node,
        bounds::{Bounds, Box3},
    },
};
use bevy_ecs::{entity::Entity, prelude::Mut, world::World};
use rayweft_outline::{Frame, FrameStyle, Veil, VeilScene};
use rayweft_render_device_api::Pipelines;
use std::collections::HashSet;
use wgpu as w;

/// 范围显示选项。虚线框与对象淡化各自独立；淡化强度限制在 0..=1。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScopeStyle {
    pub frame: bool,
    pub fade: f32,
}

/// 范围合成的视口参数。只在呈现目标合成，摄影、纯截图和离线渲染不经过。
pub struct FrameScene<'a> {
    pub pipelines: &'a Pipelines,
    pub queue: &'a w::Queue,
    pub preview: &'a Preview,
    pub meshes: &'a [Mesh],
    pub format: w::TextureFormat,
    pub size: [u32; 2],
    pub camera: Orbit,
    pub style: ScopeStyle,
}

// 虚线框用界面强调色；范围外对象退入空视口底色，不改历史也不影响出图。
const FRAME_INK: [f32; 3] = [0.147, 0.766, 0.604];
const FRAME_WIDTH: f32 = 1.5;
const FRAME_DASH: f32 = 9.;
const FRAME_DUTY: f32 = 0.55;
const FADE_SHADE: [f32; 3] = [0.035, 0.043, 0.06];

/// 只缓存组坐标下的范围和组的世界变换。转动相机时只需再投影八个角。
struct ScopeBox {
    model: glam::Mat4,
    local: Box3,
}

impl ScopeBox {
    fn collect(world: &mut World, root: Entity, members: &HashSet<Entity>) -> Option<Self> {
        if members.is_empty() {
            return None;
        }
        let model = world.get::<Node>(root)?.global;
        // 先在双精度中消去父级的大平移。先包成世界轴对齐盒再转回去会撑大旋转组。
        let basis = model.as_dmat4();
        if !basis.is_finite() || basis.determinant() == 0. {
            return None;
        }
        let inverse = basis.inverse();
        world.init_resource::<Bounds>();
        world.resource_scope(|w, mut cache: Mut<Bounds>| {
            let mut min = glam::Vec3::splat(f32::INFINITY);
            let mut max = -min;
            for &id in members {
                // 每个共享网格只取一次局部盒，按实例变换合并。任一成员无效都不画残框。
                let mesh = cache.get(w.get::<Geometry>(id)?)?;
                let relative = inverse * w.get::<Node>(id)?.global.as_dmat4();
                let placed = mesh.transformed(relative.as_mat4());
                if !placed.min.is_finite() || !placed.max.is_finite() {
                    return None;
                }
                min = min.min(placed.min);
                max = max.max(placed.max);
            }
            Some(Self {
                model,
                local: Box3 { min, max },
            })
        })
    }

    fn project(&self, vp: glam::Mat4) -> [[f32; 4]; 8] {
        let clip = vp * self.model;
        let Box3 { min, max } = self.local;
        // 角点编号的低三位依次选择 X/Y/Z 高端。保留 w，跨近面时按棱裁剪。
        std::array::from_fn(|i| {
            let p = glam::Vec4::new(
                if i & 1 == 0 { min.x } else { max.x },
                if i & 2 == 0 { min.y } else { max.y },
                if i & 4 == 0 { min.z } else { max.z },
                1.,
            );
            (clip * p).to_array()
        })
    }
}

/// 当前范围的虚线框与范围外对象淡化。与选区描边分开持有，各自缓存。
#[derive(Default)]
pub struct Scope {
    stamp: Option<(u64, u64)>,
    root: Option<Entity>,
    members: HashSet<Entity>,
    /// 上次重建时的可见性快照（内部全是 Arc）。共享快照指针相同即未变，
    /// 本帧同步即可发现隐藏集变化，无需等下一帧或逐帧深比较隐藏集。
    mask: Option<crate::clipping::Visibility>,
    bounds_dirty: bool,
    bounds: Option<ScopeBox>,
    key: Option<(Orbit, [u32; 2])>,
    corners: [[f32; 4]; 8],
    frame: Frame,
    veil: Veil,
}

impl Scope {
    /// 同步当前范围，返回是否重建了实例集。直接模式、根范围、路径全部失效
    /// 或范围无网格时都没有可画的范围；整棵树与选区都不参与判定。
    pub fn sync(
        &mut self,
        document: u64,
        trees: &Trees,
        world: &mut World,
        meshes: &[Mesh],
    ) -> bool {
        let stamp = (document, trees.revision(world));
        let root = if trees.mode(world) == SelectionMode::Hierarchical {
            // 路径可能暂含已移除实体，取最深的仍存活节点；与 scope_target 同口径。
            let path = trees.scope(world);
            path.iter()
                .rev()
                .copied()
                .find(|&id| world.get::<Node>(id).is_some())
        } else {
            None
        };
        let mask = world.get_resource::<crate::clipping::Visibility>().cloned();
        let rebuilt = self.stamp != Some(stamp)
            || self.root != root
            || crate::preview::visibility::mask_changed(self.mask.as_ref(), mask.as_ref());
        if rebuilt {
            self.stamp = Some(stamp);
            self.root = root;
            self.members = match root {
                Some(root) => {
                    let mut members = descendants(trees.get(world), &[root]);
                    if let Some(visibility) = &mask {
                        members.retain(|id| !visibility.hidden(*id));
                    }
                    members
                }
                None => HashSet::new(),
            };
            self.invalidate_bounds();
            if self.members.is_empty() {
                // 直接模式、根层和空组不拆分全场批次，也不保留深度附件。
                self.veil.clear();
            } else {
                self.veil.replace(super::partitions(meshes, &self.members));
            }
        }
        self.mask = mask;
        if self.bounds_dirty {
            self.bounds = root.and_then(|id| ScopeBox::collect(world, id, &self.members));
            self.bounds_dirty = false;
        }
        rebuilt
    }
    fn invalidate_bounds(&mut self) {
        self.bounds_dirty = true;
        self.bounds = None;
        self.key = None;
    }
    /// 位姿改变只让缓存的包围盒与遮罩失效；范围外对象移动也要更新淡化。
    pub fn moved(&mut self, id: Entity) {
        if self.root == Some(id) || self.members.contains(&id) {
            self.invalidate_bounds();
        }
        self.veil.changed();
    }
    /// 裁剪、可见性、透明裁切都会让整张可见面遮罩失效。
    pub fn visibility_changed(&mut self) {
        self.veil.changed();
    }
    /// 关闭显示、切换文档或进入摄影时清空缓存并释放 GPU 资源。
    pub fn clear(&mut self) {
        self.stamp = None;
        self.root = None;
        self.members.clear();
        self.mask = None;
        self.invalidate_bounds();
        self.frame.release();
        self.veil.clear();
    }
    /// 最小化时只释放呈现资源，范围与缓存保留。
    pub fn release(&mut self) {
        self.frame.release();
        self.veil.release();
    }
    /// 相机与画幅不变时复用齐次投影。失效后到下次同步之间不显示旧盒。
    fn project(&mut self, camera: Orbit, size: [u32; 2]) -> Option<[[f32; 4]; 8]> {
        let bounds = self.bounds.as_ref()?;
        if size.contains(&0) {
            return None;
        }
        let key = (camera, size);
        if self.key != Some(key) {
            let aspect = size[0] as f32 / size[1] as f32;
            self.corners = bounds.project(camera.matrix(aspect));
            self.key = Some(key);
        }
        Some(self.corners)
    }
    /// 根层和直接模式无须让光追呈现多提交一个空的命令缓冲。
    pub fn active(&self, style: ScopeStyle) -> bool {
        !self.members.is_empty()
            && ((style.frame && self.bounds.is_some()) || self.veil.active(style.fade))
    }

    /// 只在视口呈现目标合成。淡化按可见面遮罩盖住范围外对象，含范围框内的
    /// 非范围对象；虚线框投影当前范围几何的包围盒，范围未知时不画框。
    pub fn draw(
        &mut self,
        scene: FrameScene<'_>,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
    ) {
        let fade = scene.style.fade.clamp(0., 1.);
        if self.veil.active(fade) {
            let aspect = scene.size[0].max(1) as f32 / scene.size[1].max(1) as f32;
            let camera = rayweft_outline::Camera {
                projection: scene.camera.projection(aspect),
                view: scene.camera.world_matrix().inverse(),
            };
            let raster = Raster(scene.preview, scene.meshes);
            self.veil.draw(
                VeilScene {
                    pipelines: scene.pipelines,
                    queue: scene.queue,
                    raster: &raster,
                    format: scene.format,
                    size: scene.size,
                    camera,
                    shade: FADE_SHADE,
                    fade,
                },
                encoder,
                color,
            );
        }
        if !scene.style.frame {
            return;
        }
        let Some(corners) = self.project(scene.camera, scene.size) else {
            return;
        };
        let style = FrameStyle {
            corners,
            size: scene.size,
            ink: FRAME_INK,
            width: FRAME_WIDTH,
            dash: FRAME_DASH,
            duty: FRAME_DUTY,
        };
        self.frame.draw(
            scene.pipelines,
            scene.queue,
            scene.format,
            &style,
            encoder,
            color,
        );
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/scope_focus.rs"]
mod tests;
