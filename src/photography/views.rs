//! 摄影取景分两步：点击时固定机位、裁剪名单及绑定；保存位置确认后才求值。
use crate::render_session::FrozenView;
use anyhow::{Result, ensure};
use bevy_ecs::world::{World, WorldId};
use rayweft_view::{
    camera::Orbit,
    clipping::{Visibility, section::CapPlan},
    scene::Document,
};
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Weak},
};

pub(crate) struct PhotoViews {
    world: WorldId,
    scopes: Vec<Option<CapPlan>>,
    cameras: Vec<(Orbit, usize)>,
}

fn freeze(world: &World, scope: Option<Visibility>) -> Option<CapPlan> {
    scope
        .filter(|v| !v.is_empty() || !v.hidden_ids().is_empty())
        .map(|v| v.plan_caps(world))
}

impl PhotoViews {
    pub fn current(world: &World, camera: Orbit) -> Self {
        Self {
            world: world.id(),
            scopes: vec![freeze(world, world.get_resource::<Visibility>().cloned())],
            cameras: vec![(camera, 0)],
        }
    }

    /// 全景六面：同一眼点、按当前相机水平朝向排布，每面 90° 垂直视角与 1:1 画幅。
    /// 相机基与引擎一致（X 画面右、Y 上、Z 后，朝 -Z）；`heading` 给出真实右手方向，避免镜像。
    pub fn panorama(world: &World, camera: Orbit) -> Result<Self> {
        let cameras = super::panorama_cameras(camera)?
            .into_iter()
            .map(|pose| (pose, 0))
            .collect();
        Ok(Self {
            world: world.id(),
            scopes: vec![freeze(world, world.get_resource::<Visibility>().cloned())],
            cameras,
        })
    }

    pub fn batch(document: &mut Document, base: Orbit) -> Result<Self> {
        let frames = document
            .views()
            .shots()
            .into_iter()
            .map(|shot| shot.frame())
            .collect::<Result<Vec<_>>>()?;
        let count = frames.len();
        let mut result = Self {
            world: document.world.id(),
            scopes: Vec::new(),
            cameras: Vec::with_capacity(count),
        };
        // 同一状态只求值一次。不同状态可共享封口，但须同时匹配框身份和隐藏集；
        // 同形异主的框可能有不同图案，不能只比较可见范围或裁剪几何。
        let mut groups = HashMap::new();
        let mut equivalent: HashMap<_, Vec<(Option<Visibility>, usize)>> = HashMap::new();
        for frame in frames {
            let camera = frame.restore(base)?;
            let key = (frame.clips().clone(), frame.display_id());
            let index = match groups.entry(key) {
                Entry::Occupied(slot) => *slot.get(),
                Entry::Vacant(slot) => {
                    let scope = document.frame_visibility(&frame)?;
                    let hidden_count = scope.as_ref().map_or(0, |s| s.hidden_ids().len());
                    let matches = equivalent
                        .entry((frame.clips().clone(), hidden_count))
                        .or_default();
                    let index = if let Some((_, index)) = matches.iter().find(|(s, _)| *s == scope)
                    {
                        *index
                    } else {
                        let index = result.scopes.len();
                        matches.push((scope.clone(), index));
                        result.scopes.push(freeze(&document.world, scope));
                        index
                    };
                    *slot.insert(index)
                }
            };
            result.cameras.push((camera, index));
        }
        Ok(result)
    }

    pub fn len(&self) -> usize {
        self.cameras.len()
    }

    pub fn finish(self, check: &impl Fn() -> Result<()>) -> Result<Vec<FrozenView>> {
        let mut groups = Vec::with_capacity(self.scopes.len());
        for plan in self.scopes {
            check()?;
            groups.push(match plan {
                Some(plan) => {
                    let (scope, caps) = plan.finish(check)?;
                    (Some(scope), caps)
                }
                None => (None, Default::default()),
            });
        }
        let mut views = Vec::with_capacity(self.cameras.len());
        for (camera, index) in self.cameras {
            check()?;
            let (clips, caps) = groups[index].clone();
            views.push(FrozenView {
                camera,
                world: self.world,
                clips,
                caps,
                physical: None,
            });
        }
        Ok(views)
    }
}

#[cfg(test)]
impl FrozenView {
    pub fn batch(document: &mut Document, base: Orbit) -> Result<Vec<Self>> {
        PhotoViews::batch(document, base)?.finish(&|| Ok(()))
    }
}

// 视口是唯一强持有者。后台和回执均只持弱凭据，不延长寿命；
// 换文档或销毁视口时即使再也收不到回执，也会停止后续名单。
#[derive(Default)]
pub(crate) struct Preparation(Option<Arc<()>>);

#[derive(Clone)]
pub(crate) struct Ticket(Weak<()>);

impl Preparation {
    pub fn busy(&self) -> bool {
        self.0.is_some()
    }

    pub fn cancel(&mut self) -> bool {
        self.0.take().is_some()
    }

    pub fn submit(&mut self, enqueue: impl FnOnce(Ticket) -> Result<()>) -> Result<()> {
        ensure!(!self.busy(), "正在准备出图");
        let owner = Arc::new(());
        enqueue(Ticket(Arc::downgrade(&owner)))?;
        // 事件线程不会在本次提交返回前处理回执。拒绝入队则不占用入口。
        self.0 = Some(owner);
        Ok(())
    }

    // 身份核对包含成功和失败两条路径。迟到的错误不覆盖状态，也不释放新任务。
    pub fn accept(
        &mut self,
        ticket: Ticket,
        reply: Result<Option<Vec<FrozenView>>>,
    ) -> Option<Result<Vec<FrozenView>>> {
        let owner = self.0.as_ref()?;
        if !ticket.0.ptr_eq(&Arc::downgrade(owner)) {
            return None;
        }
        self.0 = None;
        reply.transpose()
    }
}

impl Ticket {
    pub fn run(self, views: PhotoViews) -> Result<Option<Vec<FrozenView>>> {
        let live = || self.0.strong_count() != 0;
        let result = views.finish(&|| {
            ensure!(live(), "已取消摄影准备");
            Ok(())
        });
        // 主动撤回是正常结束，不能向文件服务上报为读取失败。
        if live() { result.map(Some) } else { Ok(None) }
    }
}
