//! 原生 OpenUSD 与 MaterialX 交换。直接使用 ECS 不可变快照，不启动外部解释器。
use crate::{
    import::ModelFormat,
    native::Label,
    scene::{Document, Geometry, Node, Primitive},
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Entity, Resource, World};
use rayweft_material_api::{Recipe, Settings};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path, sync::Arc};

/// 选区另存时的摆放原点。默认保留世界坐标；其余模式把对应锚点平移到世界原点。
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "mode",
    rename_all = "snake_case",
    deny_unknown_fields,
    try_from = "SelectionOriginWire"
)]
pub enum SelectionOrigin {
    /// 保留原世界坐标，不做平移。
    #[default]
    World,
    /// 选区实际几何世界包围盒的底面中心。
    BottomCenter,
    /// 选区实际几何世界包围盒的顶面中心。
    TopCenter,
    /// 任意世界挂点（米），导出后落在原点。
    Custom { point: [f32; 3] },
}

impl SelectionOrigin {
    /// 回执与命令行共用的模式名。
    pub fn mode(self) -> &'static str {
        match self {
            Self::World => "world",
            Self::BottomCenter => "bottom_center",
            Self::TopCenter => "top_center",
            Self::Custom { .. } => "custom",
        }
    }
}

/// 反序列化中转：空结构变体让 `deny_unknown_fields` 对三个无参模式也真正拒绝多余字段。
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum SelectionOriginWire {
    World {},
    BottomCenter {},
    TopCenter {},
    Custom { point: [f32; 3] },
}

impl TryFrom<SelectionOriginWire> for SelectionOrigin {
    type Error = String;
    fn try_from(wire: SelectionOriginWire) -> std::result::Result<Self, Self::Error> {
        match wire {
            SelectionOriginWire::World {} => Ok(Self::World),
            SelectionOriginWire::BottomCenter {} => Ok(Self::BottomCenter),
            SelectionOriginWire::TopCenter {} => Ok(Self::TopCenter),
            SelectionOriginWire::Custom { point } => {
                if point.iter().any(|v| !v.is_finite()) {
                    return Err("自定义摆放挂点必须是有限的世界坐标".into());
                }
                Ok(Self::Custom { point })
            }
        }
    }
}

/// 选区导出回执：锚点与只施加在导出副本上的平移量。
#[derive(Clone, Copy, Debug)]
struct OriginReport {
    mode: &'static str,
    point: [f32; 3],
    offset: [f32; 3],
}

#[derive(Resource, Clone)]
pub struct Contents {
    pub enabled: bool,
    pub items: Vec<(usize, String, Recipe)>,
}
#[derive(Serialize, Deserialize)]
struct Look {
    name: String,
    settings: Settings,
    maps: [Option<usize>; 8],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    height: Option<usize>,
}
#[derive(Serialize)]
struct Object {
    name: String,
    parent: Option<usize>,
    matrix: [f32; 16],
    mesh: Option<usize>,
}
pub struct Export {
    contents: Contents,
    views: crate::camera::ViewSnapshot,
    environment: Option<crate::environment::Lighting>,
    nodes: Vec<Object>,
    meshes: Vec<Geometry>,
    clips: Vec<crate::transforms::clips::Record>,
    // 只保留导出快照内的活动框。后台存盘不再接触文档，也不写入运行时句柄。
    clip_nodes: HashMap<Entity, usize>,
    // 显示状态表与机位绑定。单材质导出不携带，旧语义文档在读取时迁移。
    display: Option<standards::display::Table>,
    // 仅选区导出有摆放原点；整场和单材质保持原有回执字段。
    origin: Option<OriginReport>,
}
mod material_review;
pub use material_review::{MaterialReview, ReviewedExport};
mod selection;
#[path = "plugins/standards/mod.rs"]
mod standards;

// 同一个网格只嵌入一次。指针只在本次冻结期间用作共享身份，不写入模型。
#[derive(Default)]
struct Meshes {
    ids: HashMap<*const Primitive, usize>,
    items: Vec<Geometry>,
}

impl Meshes {
    fn intern(&mut self, g: &Geometry) -> usize {
        *self
            .ids
            .entry(Arc::as_ptr(&g.0) as *const Primitive)
            .or_insert_with(|| {
                self.items.push(g.clone());
                self.items.len() - 1
            })
    }
}

/// 拖动和动画会直接改写当前世界；归档只能冻结已提交的节点和裁剪边界。
/// 只在取模型快照时检查，不干涉单材质或已交给后台的快照。
fn ensure_model_ready(world: &World) -> Result<()> {
    ensure!(
        crate::transforms::Transforms.editing_idle(world),
        "请先结束拖动或停止动画预览，再另存模型"
    );
    Ok(())
}

impl Document {
    /// `only` 是材质面板行号；整个模型按稳定的文档编号保存，允许追加和重建尚未结束。
    pub fn export_snapshot(&mut self, only: Option<usize>) -> Result<Export> {
        Export::capture_with(&mut self.world, only.is_none(), |world| {
            Contents::from_world(world, only, None)
        })
    }
}

impl Export {
    pub fn single_material(name: String, recipe: Recipe) -> Self {
        Self::new(Contents {
            enabled: true,
            items: vec![(0, name, recipe)],
        })
    }
    fn new(contents: Contents) -> Self {
        Self {
            contents,
            views: Default::default(),
            environment: None,
            nodes: vec![],
            meshes: vec![],
            clips: vec![],
            clip_nodes: HashMap::new(),
            display: None,
            origin: None,
        }
    }

    /// 仅复制节点和共享引用。即使保存期间切换模型，后台仍持有完整快照。
    pub fn capture(world: &mut World, contents: Contents, model: bool) -> Result<Self> {
        Self::capture_with(world, model, |_| Ok(contents))
    }

    // 在合并材质和收集节点前检查。直接传入配方的调用者也要走同一条路径。
    fn capture_with(
        world: &mut World,
        model: bool,
        contents: impl FnOnce(&World) -> Result<Contents>,
    ) -> Result<Self> {
        if !model {
            let material = contents(world)?;
            ensure!(material.items.len() == 1, "需要一个材质");
            return Ok(Self::new(material));
        }
        ensure_model_ready(world)?;
        let mut out = Self::new(contents(world)?);
        // 只随整场冻结；单材质和独立模型分支不继承全局光照。
        out.environment = world
            .get_resource::<crate::environment::Lighting>()
            .cloned();
        // 活动镜头是视口的叶实体，下方按标准 Camera 单独记录。不得每次重开都多出空节点。
        let camera = crate::transforms::active_camera(world);
        let tree = crate::hierarchy::Trees.get(world);
        // USD 由节点表顺序确定兄弟先后。用文档树的前序，不依赖 ECS 的分表顺序。
        let mut order: Vec<_> = tree.preorder().collect();
        ensure!(order.len() == tree.nodes.len(), "场景节点成环");
        order.retain(|id| Some(*id) != camera);
        let ids: HashMap<_, _> = order
            .iter()
            .copied()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        out.views = crate::camera::ViewSnapshot::capture(world, &ids)?;
        if let Some(cam) = crate::transforms::camera_snapshot(world)? {
            let aspect = out.views.active().map_or(1.5, |v| v.aspect_ratio);
            out.views.set_active(cam, aspect)?;
        }
        let mut meshes = Meshes::default();
        for id in order {
            let n = world.get::<Node>(id).context("场景节点已移除")?;
            let label = world.get::<Label>(id);
            let mesh = world.get::<Geometry>(id).map(|g| meshes.intern(g));
            let parent = n
                .parent
                .map(|p| ids.get(&p).copied().context("无效父节点"))
                .transpose()?;
            out.nodes.push(Object {
                name: label.map(|v| v.0.to_string()).unwrap_or_default(),
                matrix: n.local.to_cols_array(),
                mesh,
                parent,
            });
        }
        out.meshes = meshes.items;
        out.clips = crate::transforms::clips::records(world, &ids)?;
        for frame in out.views.shots().iter().chain(out.views.active.iter()) {
            frame.clips().check_world(world)?;
        }
        // 状态表随整场冻结；机位按书签顺序编号，绑定与节点一样不写运行时实体号。
        let shots: Vec<Entity> = crate::camera::Views::read(world)
            .shots()
            .into_iter()
            .map(|shot| shot.id)
            .collect();
        out.display = standards::display::capture(world, &ids, &shots)?;
        if !out.clips.is_empty() {
            out.clip_nodes = ids
                .into_iter()
                .filter(|(id, _)| crate::transforms::clips::clip(world, *id).is_some())
                .collect();
        }
        ensure!(!out.meshes.is_empty(), "没有可导出的几何");
        Ok(out)
    }
    /// 窗口可能刚收到导航输入，下一轮变换同步还未执行；冻结当前实际机位。
    pub fn set_view(&mut self, camera: crate::camera::Orbit, aspect: f32) -> Result<()> {
        self.views.set_active(camera, aspect)
    }

    /// 对照导入与重开结果。纹理按保存器实际共享的像素缓冲计数，而不是只数底色。
    pub fn summary(&self) -> serde_json::Value {
        let mut textures = std::collections::HashSet::new();
        let mut bindings = 0usize;
        for (_, _, recipe) in &self.contents.items {
            for image in recipe.maps.iter().chain([&recipe.height_map]).flatten() {
                textures.insert(Arc::as_ptr(image));
                bindings += 1;
            }
        }
        let mut report = serde_json::json!({
            "nodes": self.nodes.len(), "meshes": self.meshes.len(),
            "clip_volumes": self.clips.len(),
            "section_fills": self.clips.iter().map(|c| c.drawings.len()).sum::<usize>(),
            "instances": self.nodes.iter().filter(|n| n.mesh.is_some()).count(),
            "materials": self.contents.items.len(), "texture_bindings": bindings,
            "textures": textures.len(), "views": self.views,
            "environment": self.environment,
            "display_states": self.display.as_ref().map_or(0, |t| t.states.len()),
        });
        if let Some(origin) = &self.origin {
            report["origin"] = serde_json::json!({
                "mode": origin.mode,
                "point": origin.point,
                "offset": origin.offset,
            });
        }
        report
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.publish(&rayweft_output::Target::new_file(path)?)
    }

    /// 快照只负责编码，目标持有本次选择的覆盖范围。
    pub fn publish(&self, target: &rayweft_output::Target) -> Result<()> {
        self.require_lossless(target)?;
        self.encode(target)
    }

    fn encode(&self, target: &rayweft_output::Target) -> Result<()> {
        let ext = target
            .path()
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let material_only = self.nodes.is_empty();
        let message = if material_only {
            "单材质仅支持标准 USDZ 单文件或 MTLX，请选择匹配的文件扩展名"
        } else {
            "请选择匹配的标准文件扩展名"
        };
        ensure!(
            if material_only {
                matches!(ext.as_str(), "usdz" | "mtlx")
            } else {
                matches!(ext.as_str(), "usd" | "usdc" | "usda" | "usdz")
            },
            "{message}"
        );
        let dir = tempfile::tempdir_in(target.directory())?;
        let mut textures = HashMap::new();
        let mut looks = Vec::new();
        let mut lookup = HashMap::new();
        for (id, name, r) in &self.contents.items {
            let mut maps = [None; 8];
            let mut height = None;
            for (img, slot_ref) in r
                .maps
                .iter()
                .chain([&r.height_map])
                .zip(maps.iter_mut().chain([&mut height]))
            {
                if let Some(img) = img {
                    let slot = textures.len();
                    let key = Arc::as_ptr(img);
                    if let std::collections::hash_map::Entry::Vacant(e) = textures.entry(key) {
                        img.save(dir.path().join(format!("t{slot}.png")))?;
                        e.insert(slot);
                    }
                    *slot_ref = Some(textures[&key]);
                }
            }
            lookup.insert(*id, looks.len());
            looks.push(Look {
                name: name.clone(),
                settings: r.settings.clone(),
                maps,
                height,
            });
        }
        standards::publish(self, &looks, &lookup, dir.path(), target, &ext)
    }
}
pub(crate) const MATERIAL_INPUTS: &[&str] = &["usdz", "mtlx"];

/// 读取单材质 USDZ 单文件（贴图随包）或 MaterialX 文本，供「载入材质」复用。
pub fn load_material(path: &Path) -> Result<Recipe> {
    load_material_with(
        path,
        &crate::texture_plugins::Catalog::discover().snapshot()?,
    )
}
pub fn load_material_with(
    path: &Path,
    textures: &crate::texture_plugins::Snapshot<'_>,
) -> Result<Recipe> {
    standards::material(path, textures)
}
pub struct Usd;
impl ModelFormat for Usd {
    fn extensions(&self) -> &'static [&'static str] {
        &["usd", "usdc", "usda", "usdz"]
    }
    fn import(
        &self,
        path: &Path,
        textures: &crate::texture_plugins::Snapshot<'_>,
        _: &(dyn Fn(&'static str) + Sync),
    ) -> Result<Document> {
        standards::scene(path, textures)
    }
}

#[cfg(test)]
#[path = "../tests/unit/export_origin.rs"]
mod tests;

#[cfg(test)]
#[path = "../tests/unit/material_limits.rs"]
mod material_limits;
