//! 从文档实体解析硬件对象槽。共享网格号和光栅批次号都不能代替这个映射。
use super::Trace;
use crate::{
    clipping::{Table, Visibility},
    native::InstanceBindings,
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::world::WorldId;

impl Trace {
    /// 相机或场景提交之后、首段查询之前同步。场景重建会使引擎侧绑定失效。
    pub fn sync_camera_clips(
        &mut self,
        world: WorldId,
        snapshot: Option<&Visibility>,
    ) -> Result<bool> {
        // 显示隐藏与裁剪框正交：无框文档也必须有掩码，隐藏作用于全部光线而不是主光裁剪。
        let rebuilt = self.sync_hidden(world, snapshot)?;
        let Some(next) = snapshot.filter(|v| !v.is_empty()) else {
            if self.core.camera_clips_bound() {
                self.core.clear_camera_clips();
            }
            self.camera_clips = None;
            return Ok(rebuilt);
        };
        if let Some(bindings) = &self.bindings {
            ensure!(bindings.world == world, "相机裁剪和几何来自不同文档");
        }
        if self.core.camera_clips_bound()
            && let Some(old) = &self.camera_clips
        {
            if old.same_snapshot(next) {
                return Ok(rebuilt);
            }
            if old.same_filters(next) {
                let changes: Vec<_> = old
                    .boxes()
                    .iter()
                    .zip(next.boxes())
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                    .map(|(i, (_, b))| (i, b.rows()))
                    .collect();
                self.core.move_camera_clips(&changes)?;
                self.camera_clips = Some(next.clone());
                return Ok(rebuilt);
            }
        }

        let shared = next.boxes().iter().all(|b| b.unrestricted());
        if !shared {
            // 直接交给 ThreeRT 加载的整件资产只有一个对象，不能推测其内部实体的槽号。
            ensure!(
                self.bindings.is_some() && !self.world.objects.contains_key(&super::WHOLE_ASSET),
                "该资产缺少逐实例绑定，不能使用带对象筛选的相机裁剪"
            );
        }
        let slots = self
            .bindings
            .iter()
            .flat_map(|b| b.objects.iter())
            .filter_map(|(&entity, &index)| {
                let id = match InstanceBindings::object_id(index) {
                    Ok(id) => id,
                    Err(e) => return Some(Err(e)),
                };
                if let Some(slot) = self.core.camera_object_slot(id) {
                    // 原地隐藏的实例仍有槽，撤销恢复时不需要重编筛选表。
                    return Some(Ok((entity, slot)));
                }
                if self.world.objects.get(&id).is_some_and(|o| !o.visible) {
                    return None;
                }
                Some(Err(anyhow::anyhow!(
                    "裁剪实体 {entity} 缺少硬件对象槽 {id}"
                )))
            });
        let table = Table::try_build(
            next,
            self.core.camera_object_capacity(),
            slots,
            self.core.g.device.limits().max_storage_buffer_binding_size as usize,
        )
        .context("建立相机裁剪表")?;
        self.core
            .set_camera_clips(shared, &table.spans, &table.refs, &table.rows)?;
        self.camera_clips = Some(next.clone());
        Ok(rebuilt)
    }
}
