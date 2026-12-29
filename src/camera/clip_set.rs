//! 机位只冻结框的成员身份，不复制框的位姿、过滤或启用状态。
use crate::transforms::clips::clip;
use anyhow::{Result, ensure};
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};
use std::sync::Arc;

/// None 跟随场景（旧文件语义）；Some([]) 明确不用任何独立框。
/// WorldId 限制机位的作用域，避免另一文档恰好重用相同实体号。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ClipSet(Option<(WorldId, Arc<[Entity]>)>);

impl ClipSet {
    pub(crate) const SCENE: Self = Self(None);

    pub fn empty(w: &World) -> Self {
        Self(Some((w.id(), Arc::from([]))))
    }

    /// 交换层重映射后的名单：不校验目标是否存在，由调用方负责过滤。
    pub(crate) fn from_ids(w: &World, mut ids: Vec<Entity>) -> Self {
        ids.sort_unstable();
        ids.dedup();
        Self(Some((w.id(), ids.into())))
    }

    pub fn only(w: &World, mut ids: Vec<Entity>) -> Result<Self> {
        ids.sort_unstable();
        ids.dedup();
        for &id in &ids {
            ensure!(
                clip(w, id).is_some(),
                "机位需要当前文档中的裁剪框：{}",
                id.to_bits()
            );
        }
        Ok(Self(Some((w.id(), ids.into()))))
    }

    /// 返回原始引用，包含暂时删除的目标。停放期间查询不到 Node，撤销后原句柄重新生效。
    pub fn ids(&self) -> Option<&[Entity]> {
        self.0.as_ref().map(|(_, ids)| ids.as_ref())
    }

    pub(crate) fn check_world(&self, w: &World) -> Result<()> {
        ensure!(
            self.0.as_ref().is_none_or(|(world, _)| *world == w.id()),
            "裁剪框机位属于另一文档"
        );
        Ok(())
    }

    /// 追加时实体由同一批节点表分配；只改身份，不改变目标文档的活动相机。
    pub(crate) fn remap(
        &self,
        world: WorldId,
        ids: &std::collections::HashMap<Entity, Entity>,
    ) -> Self {
        let Some(old) = self.ids() else {
            return Self::default();
        };
        let mut mapped: Vec<_> = old.iter().filter_map(|id| ids.get(id).copied()).collect();
        mapped.sort_unstable();
        Self(Some((world, mapped.into())))
    }

    pub fn includes(&self, id: Entity) -> bool {
        self.ids().is_none_or(|ids| ids.binary_search(&id).is_ok())
    }
}
