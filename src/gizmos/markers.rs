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
