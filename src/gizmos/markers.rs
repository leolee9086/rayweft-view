//! 场景标记只描述编辑器图形。贡献者按组件批量查询；这里不认识灯、发射器等实体类型。
use super::Gizmos;
use anyhow::{Result, ensure};
use bevy_ecs::prelude::{Entity, World};
use cordis::Context;
use glam::{Mat4, Vec3};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Default)]
pub struct MarkerView {
    /// 正在检查的主选实体。关闭属性时保留场景标记，但不显示编辑细节。
    pub editing: Option<Entity>,
    /// 按贡献的注册名隔离细节开关。一个节点可同时带有多个插件的组件。
    hidden_details: BTreeSet<&'static str>,
}

impl MarkerView {
    pub fn focus(&mut self, entity: Option<Entity>) {
        if self.editing != entity {
            self.hidden_details.clear();
            self.editing = entity;
        }
    }

    pub fn details(&self, provider: &str) -> bool {
        !self.hidden_details.contains(provider)
    }

    pub fn set_details(&mut self, provider: &'static str, visible: bool) {
        if visible {
            self.hidden_details.remove(provider);
        } else {
            self.hidden_details.insert(provider);
        }
    }
}

/// 锚点用世界坐标，轮廓相对锚点用逻辑点。图形由贡献者共享，命中半径为零时只画不选。
pub struct Icon {
    pub entity: Entity,
    pub anchor: Vec3,
    pub paths: &'static [&'static [[f32; 2]]],
    pub rgb: [u8; 3],
    pub hit_radius: f32,
}

/// 仅作说明的三维折线。局部顶点经变换后按世界尺度投影，不参与屏幕命中。
pub struct Wireframe {
    pub transform: Mat4,
    pub paths: Arc<[Vec<Vec3>]>,
    pub rgba: [u8; 4],
    pub width: f32,
}

/// 插件交出的局部范围，不把辅助线或抓手加入模型几何。
#[derive(Clone, Copy)]
pub struct BoxMarker {
    pub entity: Entity,
    pub transform: Mat4,
    pub shape: crate::clipping::ClipVolume,
    pub selected: bool,
    pub rgb: [u8; 3],
}

/// 仅用于等比缩放的几何范围。与裁剪框不同，平面可以没有厚度，不能给它虚构对角。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelBox {
    pub min: Vec3,
    pub max: Vec3,
    pub transform: Mat4,
}

impl ModelBox {
    /// 叶模型保留局部朝向。组和多选合并各实例的世界盒，与选区描边用同一棵活动树。
    pub fn selection(
        trees: &crate::hierarchy::Trees,
        w: &mut World,
        roots: &[Entity],
    ) -> Option<Self> {
        use crate::scene::{Geometry, Node, bounds::Bounds};
        use bevy_ecs::prelude::Mut;
        let tree = trees.get(w);
        let ids = crate::preview::outline::descendants(tree, roots);
        let local = roots.len() == 1 && ids.len() == 1 && ids.contains(&roots[0]);
        if ids.is_empty() {
            return None;
        }
        w.init_resource::<Bounds>();
        w.resource_scope(|w, mut cache: Mut<Bounds>| {
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = -min;
            let mut transform = Mat4::IDENTITY;
            for id in ids {
                let global = w.get::<Node>(id)?.global;
                let Some(b) = cache.get(w.get::<Geometry>(id)?) else {
                    continue;
                };
                let b = if local {
                    transform = global;
                    b
                } else {
                    b.transformed(global)
                };
                min = min.min(b.min);
                max = max.max(b.max);
            }
            let size = max - min;
            (size.is_finite() && size.max_element() > 0.).then_some(Self {
                min,
                max,
                transform,
            })
        })
    }

    pub fn point(self, sides: [i8; 3]) -> Vec3 {
        let xyz = std::array::from_fn(|i| {
            if sides[i] < 0 {
                self.min[i]
            } else {
                self.max[i]
            }
        });
        self.transform.transform_point3(Vec3::from_array(xyz))
    }
}

#[derive(Default)]
pub struct Markers {
    pub boxes: Vec<BoxMarker>,
    pub icons: Vec<Icon>,
    pub wires: Vec<Wireframe>,
}

type Provider = Arc<dyn Fn(&World, &MarkerView, &mut Markers) + Send + Sync>;
pub(super) type Providers = Arc<BTreeMap<String, Provider>>;

impl Gizmos {
    pub fn register_markers(
        self: &Arc<Self>,
        ctx: &Context,
        name: &str,
        contribute: impl Fn(&World, &MarkerView, &mut Markers) + Send + Sync + 'static,
    ) -> Result<()> {
        ensure!(!name.trim().is_empty(), "标记名为空");
        let mut providers = self.markers.write().unwrap();
        ensure!(!providers.contains_key(name), "标记已注册：{name}");
        let weak = Arc::downgrade(self);
        let key = name.to_owned();
        ctx.effect_sync(move || {
            if let Some(api) = weak.upgrade() {
                Arc::make_mut(&mut api.markers.write().unwrap()).remove(&key);
            }
        })?;
        Arc::make_mut(&mut providers).insert(name.to_owned(), Arc::new(contribute));
        Ok(())
    }

    pub fn collect_markers(&self, world: &World, view: &MarkerView, out: &mut Markers) {
        out.boxes.clear();
        out.icons.clear();
        out.wires.clear();
        // 只在装卸时复制注册表，调用插件时不持锁。
        let providers = self.markers.read().unwrap().clone();
        for draw in providers.values() {
            draw(world, view, out);
        }
    }
}
