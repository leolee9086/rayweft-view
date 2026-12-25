//! 裁剪框命令。队列只携带本次输入；执行时从文档取未修改的面、开关和过滤。
use super::{
    Transforms,
    clips::{Clip, clip},
    operation::{Operation, Outcome, Publish, Request, Target},
};
use crate::clipping::{ClipVolume, Filter};
use anyhow::{Context, Result};
use bevy_ecs::{entity::Entity, world::World};
use glam::{Mat4, Vec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::Arc};

/// 过滤名单整组替换。缺省包含集表示全部实例，空包含集表示一个也不裁。
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    pub include: Option<Vec<String>>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

impl Targets {
    pub fn snapshot(filter: &Filter) -> Self {
        let handles = |ids: &HashSet<Entity>| {
            let mut values: Vec<_> = ids.iter().map(|id| id.to_bits().to_string()).collect();
            values.sort_unstable();
            values
        };
        Self {
            include: filter.include.as_ref().map(handles),
            exclude: handles(&filter.exclude),
        }
    }

    fn resolve(&self, api: &Transforms, w: &World) -> Result<Arc<Filter>> {
        let ids = |handles: &Vec<String>| {
            handles
                .iter()
                .map(|h| {
                    api.resolve(w, h)
                        .with_context(|| format!("裁剪过滤目标不可用 {h}"))
                })
                .collect::<Result<_>>()
        };
        Ok(Arc::new(Filter {
            include: self.include.as_ref().map(ids).transpose()?,
            exclude: ids(&self.exclude)?,
        }))
    }
}

/// 每侧按 XYZ 三轴整体写入，数组内的 null 关闭该面；省略这一侧则保持原值。
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub enabled: Option<bool>,
    pub lower: Option<[Option<f32>; 3]>,
    pub upper: Option<[Option<f32>; 3]>,
    pub filter: Option<Targets>,
}

impl Edit {
    pub fn create(self, name: String, position: [f32; 3]) -> Operation {
        Operation::document(Command::Create {
            name,
            position,
            edit: self,
        })
    }

    pub fn on(self, target: Target) -> Operation {
        Operation::document(Command::Configure { target, edit: self })
    }

    fn resolve(&self, api: &Transforms, w: &World, prior: Option<&Clip>) -> Result<Clip> {
        let (lower, upper) = prior.map_or(([None; 3], [None; 3]), |c| c.shape.bounds());
        Ok(Clip {
            enabled: self
                .enabled
                .unwrap_or_else(|| prior.is_none_or(|c| c.enabled)),
            shape: ClipVolume::new(self.lower.unwrap_or(lower), self.upper.unwrap_or(upper))?,
            filter: match &self.filter {
                Some(targets) => targets.resolve(api, w)?,
                None => prior.map(|c| c.filter.clone()).unwrap_or_default(),
            },
        })
    }
}

/// 仅在点击新建时取当前活动几何的世界包围范围，平面模型也能得到有厚度的框。
/// 复用拾取的局部盒，实例只需变换中心和半径，不逐顶点扫描重复网格。
pub fn fit_scene(name: String) -> Operation {
    Operation::document(FitScene {
        name,
        source: FitSource::Scene,
        edit: Edit::default(),
        position: None,
    })
}

/// 仅创建时读取目标及其子孙的尺寸。世界位置、六面与过滤都可独立指定，
/// 不把来源设为父节点或隐式包含名单。
pub fn fit_branch(
    name: String,
    source: Target,
    edit: Edit,
    position: Option<[f32; 3]>,
) -> Operation {
    Operation::document(FitScene {
        name,
        source: FitSource::Branch(source),
        edit,
        position,
    })
}

/// 从同一批几何实例同时确定世界边界和过滤名单，只产生一次创建历史。
pub fn fit_bound(name: String, targets: Vec<Target>) -> Operation {
    Operation::document(FitScene {
        name,
        source: FitSource::Bound(targets),
        edit: Edit::default(),
        position: None,
    })
}

enum FitSource {
    Scene,
    Branch(Target),
    Bound(Vec<Target>),
}

impl FitSource {
    fn targets(&self) -> Result<Option<&[Target]>> {
        Ok(match self {
            Self::Scene => None,
            Self::Branch(one) => Some(std::slice::from_ref(one)),
            Self::Bound(many) => {
                anyhow::ensure!(!many.is_empty(), "请选择要绑定的模型或组合");
                Some(many)
            }
        })
    }
}

struct FitScene {
    name: String,
    source: FitSource,
    edit: Edit,
    position: Option<[f32; 3]>,
}

impl Request for FitScene {
    fn validate(&self, api: &Transforms, w: &World) -> Result<()> {
        super::tree::name(&self.name)?;
        for target in self.source.targets()?.into_iter().flatten() {
            target.resolve(api, w)?;
        }
        Ok(())
    }

    fn execute(
        self: Box<Self>,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> Result<Outcome> {
        use crate::scene::{Geometry, Node, bounds::Bounds};
        use bevy_ecs::prelude::Mut;
        let mut branch = Vec::new();
        if let Some(targets) = self.source.targets()? {
            let ids = targets
                .iter()
                .map(|t| t.resolve(api, w))
                .collect::<Result<Vec<_>>>()?;
            let mut roots = Vec::new();
            super::for_each_root(w, &ids, |id, _| {
                roots.push(id);
                Ok(())
            })?;
            for id in roots {
                branch.extend(super::tree::branch_ids(w, id)?);
            }
        }
        let mut bound = matches!(self.source, FitSource::Bound(_)).then(HashSet::new);
        w.init_resource::<Bounds>();
        let (min, max) = w.resource_scope(|w, mut cache: Mut<Bounds>| {
            cache.prune();
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = -min;
            let mut include = |(id, node, geometry): (Entity, &Node, &Geometry)| {
                let Some(b) = cache.get(geometry) else {
                    return;
                };
                if let Some(ids) = &mut bound {
                    ids.insert(id);
                }
                let world = b.transformed(node.global);
                min = min.min(world.min);
                max = max.max(world.max);
            };
            if !matches!(self.source, FitSource::Scene) {
                // 同一份活动拓扑快照里，组合节点只有姿态、没有几何。
                for &id in &branch {
                    if let Some(mesh) = w.get::<Geometry>(id) {
                        include((id, w.get::<Node>(id).context("取尺寸时节点已移除")?, mesh));
                    }
                }
            } else {
                w.query::<(Entity, &Node, &Geometry)>()
                    .iter(w)
                    .for_each(include);
            }
            Ok::<_, anyhow::Error>((min, max))
        })?;
        let size = max - min;
        anyhow::ensure!(
            size.is_finite(),
            "{}没有可取尺寸的网格，请指定裁剪面和位置",
            if !matches!(self.source, FitSource::Scene) {
                "选中的分支"
            } else {
                "场景"
            }
        );
        // 初始每边留 1% 余量，扁平轴至少留出 1 cm，后续由使用者精确指定。
        let radius = size * 0.5 + Vec3::splat((size.max_element() * 0.01).max(0.01));
        let center = min + size * 0.5;
        let mut edit = self.edit;
        edit.lower
            .get_or_insert_with(|| (-radius).to_array().map(Some));
        edit.upper
            .get_or_insert_with(|| radius.to_array().map(Some));
        let mut config = edit.resolve(api, w, None)?;
        if let Some(ids) = bound {
            config.filter = Arc::new(Filter {
                include: Some(ids),
                ..Default::default()
            });
        }
        let origin = self.position.map(Vec3::from_array).unwrap_or(center);
        create(
            api,
            w,
            publish,
            &self.name,
            Mat4::from_translation(origin),
            config,
        )
    }
}

fn create(
    api: &Transforms,
    w: &mut World,
    publish: &mut Publish<'_>,
    name: &str,
    global: Mat4,
    config: Clip,
) -> Result<Outcome> {
    let (id, update) = api.create_clip(w, name, global, config, publish)?;
    Ok(Outcome {
        created: Some(id),
        update,
    })
}

enum Command {
    Create {
        name: String,
        position: [f32; 3],
        edit: Edit,
    },
    Configure {
        target: Target,
        edit: Edit,
    },
}

// 目标句柄和配置在同一次文档借用内解析。新建没有目标，配置必有活动目标。
enum Resolved<'a> {
    Create(&'a str, Mat4, Clip),
    Configure(Entity, Clip),
}

impl Command {
    fn resolve(&self, api: &Transforms, w: &World) -> Result<Resolved<'_>> {
        match self {
            Self::Create {
                name,
                position,
                edit,
            } => Ok(Resolved::Create(
                name,
                Mat4::from_translation(Vec3::from_array(*position)),
                edit.resolve(api, w, None)?,
            )),
            Self::Configure { target, edit } => {
                let id = target.resolve(api, w)?;
                let prior = clip(w, id).context("请选择裁剪框")?;
                Ok(Resolved::Configure(id, edit.resolve(api, w, Some(prior))?))
            }
        }
    }
}

impl Request for Command {
    fn validate(&self, api: &Transforms, w: &World) -> Result<()> {
        match self.resolve(api, w)? {
            Resolved::Create(name, global, config) => {
                super::tree::name(name)?;
                config.check_targets(w)?;
                crate::clipping::Placed::shared(config.shape, global, config.filter)?;
                Ok(())
            }
            Resolved::Configure(_, config) => config.check_targets(w),
        }
    }

    fn execute(
        self: Box<Self>,
        api: &Transforms,
        w: &mut World,
        publish: &mut Publish<'_>,
    ) -> Result<Outcome> {
        match self.resolve(api, w)? {
            Resolved::Create(name, global, config) => create(api, w, publish, name, global, config),
            Resolved::Configure(id, config) => {
                let update = api
                    .configure_clip(w, id, config, publish)?
                    .unwrap_or_default();
                Ok(Outcome {
                    created: None,
                    update,
                })
            }
        }
    }
}
