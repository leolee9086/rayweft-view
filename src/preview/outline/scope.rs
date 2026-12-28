//! 当前范围的独立虚线框与范围外对象淡化。
//! 范围是进入路径最内层仍存活组合的后代，不是选区，也不是整棵树；根范围与直接模式不画。
//! 实例集只在文档、结构版本或范围根改变时重建；位姿变化只刷新失效的包围盒与遮罩。
//! 虚线框投影缓存的包围盒；淡化按可见面遮罩只盖住范围外对象，两者都只在呈现目标合成。
use super::{Raster, descendants};
use crate::{
    camera::Orbit,
    hierarchy::{SelectionMode, Trees},
    preview::{Mesh, Preview},
    scene::Node,
};
use bevy_ecs::{entity::Entity, world::World};
use rayweft_outline::{Footprint, Frame, FrameStyle, MAX_BOXES, Veil, VeilScene};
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

/// 当前范围的虚线框与范围外对象淡化。与选区描边分开持有，各自缓存。
#[derive(Default)]
pub struct Scope {
    stamp: Option<(u64, u64)>,
    root: Option<Entity>,
    members: HashSet<Entity>,
    footprint: Footprint,
    key: Option<(Orbit, [u32; 2])>,
    rect: Option<[f32; 4]>,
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
        let rebuilt = self.stamp != Some(stamp) || self.root != root;
        if rebuilt {
            self.stamp = Some(stamp);
            self.root = root;
            self.members = match root {
                Some(root) => descendants(trees.get(world), &[root]),
                None => HashSet::new(),
            };
            self.footprint.invalidate();
            self.key = None;
            if self.members.is_empty() {
                // 直接模式、根层和空组不拆分全场批次，也不保留深度附件。
                self.veil.clear();
            } else {
                self.veil.replace(super::partitions(meshes, &self.members));
            }
        }
        if self.footprint.stale() {
            self.key = None;
            super::refresh_footprint(
                &mut self.footprint,
                world,
                &self.members,
                self.members.len() > MAX_BOXES,
            );
        }
        rebuilt
    }
    /// 位姿改变只让缓存的包围盒与遮罩失效；范围外对象移动也要更新淡化。
    pub fn moved(&mut self, id: Entity) {
        let inside = self.members.contains(&id);
        if inside {
            self.footprint.invalidate();
            self.key = None;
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
        self.footprint.invalidate();
        self.key = None;
        self.rect = None;
        self.frame.release();
        self.veil.clear();
    }
    /// 最小化时只释放呈现资源，范围与缓存保留。
    pub fn release(&mut self) {
        self.frame.release();
        self.veil.release();
    }
    /// 当前范围的屏幕框（物理像素，左上原点）。相机与画幅不变时复用上次投影。
    fn project(&mut self, camera: Orbit, size: [u32; 2]) -> Option<[f32; 4]> {
        let key = (camera, size);
        if self.key != Some(key) {
            let aspect = size[0].max(1) as f32 / size[1].max(1) as f32;
            let vp = camera.projection(aspect) * camera.world_matrix().inverse();
            self.rect = self.footprint.frame(vp, size);
            self.key = Some(key);
        }
        self.rect
    }
    /// 根层和直接模式无须让光追呈现多提交一个空的命令缓冲。
    pub fn active(&self, style: ScopeStyle) -> bool {
        !self.members.is_empty() && (style.frame || self.veil.active(style.fade))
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
        let Some(rect) = self.project(scene.camera, scene.size) else {
            return;
        };
        let width = FRAME_WIDTH
            .min(rect[2] - rect[0])
            .min(rect[3] - rect[1])
            .max(0.);
        if width <= 0. {
            return;
        }
        let style = FrameStyle {
            rect,
            ink: FRAME_INK,
            width,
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
