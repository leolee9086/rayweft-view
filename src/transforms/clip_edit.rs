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
        source: None,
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
        source: Some(source),
        edit,
        position,
    })
}

struct FitScene {
    name: String,
    source: Option<Target>,
    edit: Edit,
    position: Option<[f32; 3]>,
}

impl Request for FitScene {
    fn validate(&self, api: &Transforms, w: &World) -> Result<()> {
        super::tree::name(&self.name)?;
        if let Some(target) = &self.source {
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
        let branch = self
            .source
            .as_ref()
            .map(|source| {
                let id = source.resolve(api, w)?;
                super::tree::branch_ids(w, id)
            })
            .transpose()?;
        w.init_resource::<Bounds>();
        let (min, max) = w.resource_scope(|w, mut cache: Mut<Bounds>| {
            cache.prune();
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = -min;
            let mut include = |(node, geometry): (&Node, &Geometry)| {
                let Some(b) = cache.get(geometry) else {
                    return;
                };
                let half = (b.max - b.min) * 0.5;
                let center = node.global.transform_point3(b.min + half);
                let extent = glam::Mat3::from_mat4(node.global).abs() * half;
                min = min.min(center - extent);
                max = max.max(center + extent);
            };
            if let Some(ids) = &branch {
                // 同一份活动拓扑快照里，组合节点只有姿态、没有几何。
                for &id in ids {
                    if let Some(mesh) = w.get::<Geometry>(id) {
                        include((w.get::<Node>(id).context("取尺寸时节点已移除")?, mesh));
                    }
                }
            } else {
                w.query::<(&Node, &Geometry)>().iter(w).for_each(include);
            }
            Ok::<_, anyhow::Error>((min, max))
        })?;
        let size = max - min;
        anyhow::ensure!(
            size.is_finite(),
            "{}没有可取尺寸的网格，请指定裁剪面和位置",
            if branch.is_some() {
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
        edit.create(
            self.name,
            self.position.unwrap_or_else(|| center.to_array()),
        )
        .execute(api, w, publish)
    }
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
            Resolved::Create(name, global, config) => {
                let (id, update) = api.create_clip(w, name, global, config, publish)?;
                Ok(Outcome {
                    created: Some(id),
                    update,
                })
            }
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
