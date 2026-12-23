//! 每批实例只维护一份可见性表。选区和材质不参与生成，也不改变实例编号。
use super::{Mesh, Preview};
use crate::clipping::{Rows, Table, Visibility};
use anyhow::Result;
use bevy_ecs::entity::Entity;
use wgpu::{self as w, util::DeviceExt};

/// 所有实例共用同一组框时，不展开一份十万项的变化清单。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Affected {
    All,
    Instance(Entity),
}

pub(super) struct Binding {
    group: w::BindGroup,
    buffers: [w::Buffer; 3],
}

impl Binding {
    fn new(device: &w::Device, pipeline: &w::RenderPipeline, data: [&[u8]; 3]) -> Self {
        let buffers = data.map(|contents| {
            device.create_buffer_init(&w::util::BufferInitDescriptor {
                label: Some("instance visibility"),
                contents,
                usage: w::BufferUsages::STORAGE | w::BufferUsages::COPY_DST,
            })
        });
        let group = device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("instance visibility"),
            layout: &pipeline.get_bind_group_layout(2),
            entries: &[0, 1, 2].map(|i| w::BindGroupEntry {
                binding: i as u32,
                resource: buffers[i].as_entire_binding(),
            }),
        });
        Self { group, buffers }
    }

    pub(super) fn empty(device: &w::Device, pipeline: &w::RenderPipeline) -> Self {
        Self::new(
            device,
            pipeline,
            [&[0; 8], &[0; 4], &[0; size_of::<Rows>()]],
        )
    }
}

#[derive(Default)]
pub(super) struct Cache {
    snapshot: Option<Visibility>,
    table: Table,
    binding: Option<Binding>,
}

impl Mesh {
    /// 静帧只比较快照身份；移动框时保留槽映射，仅上传有变化的表。
    pub fn sync_visibility(
        &mut self,
        device: &w::Device,
        queue: &w::Queue,
        preview: &Preview,
        snapshot: Option<&Visibility>,
        mut changed: impl FnMut(Affected),
    ) -> Result<()> {
        let snapshot = snapshot.filter(|s| !s.boxes().is_empty());
        match (self.visibility.snapshot.as_ref(), snapshot) {
            (None, None) => return Ok(()),
            (Some(old), Some(new)) if old.same_snapshot(new) => return Ok(()),
            (Some(old), Some(new)) if old.same_filters(new) => {
                // 只移动框：沿用全部槽位和引用，按行写入，不为未命中的实例重新筛选。
                let cache = &mut self.visibility;
                if let Some(binding) = &cache.binding {
                    for (i, (row, b)) in cache.table.rows.iter_mut().zip(new.boxes()).enumerate() {
                        let next = b.rows();
                        if *row == next {
                            continue;
                        }
                        *row = next;
                        queue.write_buffer(
                            &binding.buffers[2],
                            (i * size_of::<Rows>()) as u64,
                            bytemuck::bytes_of(row),
                        );
                        if b.unrestricted() {
                            changed(Affected::All);
                        } else if let Some(ids) = b.included() {
                            for &id in ids {
                                if self.slots.contains_key(&id) && b.applies(id) {
                                    changed(Affected::Instance(id));
                                }
                            }
                        } else {
                            for &id in self.slots.keys() {
                                if b.applies(id) {
                                    changed(Affected::Instance(id));
                                }
                            }
                        }
                    }
                }
                cache.snapshot = Some(new.clone());
                return Ok(());
            }
            _ => {}
        }
        let limits = device.limits();
        let limit = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size)
            .min(u32::MAX as u64);
        let table = match snapshot {
            Some(s) => Table::build(
                s,
                self.slots.len(),
                self.slots.iter().map(|(&id, &(slot, _))| (id, slot)),
                limit as usize,
            )?,
            None => Table::default(),
        };
        let old = &mut self.visibility;
        if self.slots.len() > 1 && old.table.spans.len() <= 1 && table.spans.len() <= 1 {
            if old.table.at(0).ne(table.at(0)) {
                changed(Affected::All);
            }
        } else {
            for (&id, &(slot, _)) in &self.slots {
                if old.table.at(slot).ne(table.at(slot)) {
                    changed(Affected::Instance(id));
                }
            }
        }
        let data = table.data();
        if table.refs.is_empty() {
            old.binding = None;
        } else if let Some(binding) = &old.binding
            && binding
                .buffers
                .iter()
                .zip(data)
                .all(|(buf, bytes)| buf.size() == bytes.len() as u64)
        {
            for ((buf, before), after) in binding.buffers.iter().zip(old.table.data()).zip(data) {
                if before != after {
                    queue.write_buffer(buf, 0, after);
                }
            }
        } else {
            old.binding = Some(Binding::new(device, &preview.pipeline, data));
        }
        old.snapshot = snapshot.cloned();
        old.table = table;
        Ok(())
    }

    pub fn visibility_bytes(&self) -> u64 {
        self.visibility
            .binding
            .as_ref()
            .map_or(0, |b| b.buffers.iter().map(w::Buffer::size).sum())
    }

    pub(super) fn visibility_group<'a>(&'a self, preview: &'a Preview) -> &'a w::BindGroup {
        &self
            .visibility
            .binding
            .as_ref()
            .unwrap_or(&preview.unrestricted)
            .group
    }
}
