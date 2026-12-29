//! 几何裁剪和透明裁切沿用同一实例编号。两张表独立更新，均可只绑定一行。
use super::{Mesh, Preview};
use crate::clipping::{Rows, Table, Visibility};
use anyhow::{Result, ensure};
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
    cutouts: w::Buffer,
}

fn storage(device: &w::Device, contents: &[u8]) -> w::Buffer {
    // 空表在着色器里仍需可绑定的非零长度；内容不会被引用。
    let empty = [0u8; 4];
    let bytes: &[u8] = if contents.is_empty() {
        &empty
    } else {
        contents
    };
    device.create_buffer_init(&w::util::BufferInitDescriptor {
        label: Some("instance visibility"),
        contents: bytes,
        usage: w::BufferUsages::STORAGE | w::BufferUsages::COPY_DST,
    })
}

impl Binding {
    fn new(
        device: &w::Device,
        pipeline: &w::RenderPipeline,
        buffers: [w::Buffer; 3],
        cutouts: w::Buffer,
    ) -> Self {
        let [spans, references, volumes] = &buffers;
        let resources = [spans, references, volumes, &cutouts];
        let group = device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("instance visibility"),
            layout: &pipeline.get_bind_group_layout(2),
            entries: &[0, 1, 2, 3].map(|i| w::BindGroupEntry {
                binding: i as u32,
                resource: resources[i].as_entire_binding(),
            }),
        });
        Self {
            group,
            buffers,
            cutouts,
        }
    }

    pub(super) fn empty(device: &w::Device, pipeline: &w::RenderPipeline) -> Self {
        // 普通网格沿用原有贴图阈值，不为每个实例展开材质数据。
        Self::new(
            device,
            pipeline,
            [
                storage(device, &[0; 8]),
                storage(device, &[0; 4]),
                storage(device, &[0; size_of::<Rows>()]),
            ],
            storage(device, bytemuck::bytes_of(&[1.0f32, 0.5])),
        )
    }
}

#[derive(Default)]
pub(super) struct Cache {
    snapshot: Option<Visibility>,
    table: Table,
    binding: Option<Binding>,
}

/// 预览只跟踪有框或有隐藏几何的快照；其余情况等同于无限制。
pub(super) fn tracked(snapshot: Option<&Visibility>) -> Option<&Visibility> {
    snapshot.filter(|s| !s.boxes().is_empty() || s.hides_geometry())
}

fn same_mask(a: &Visibility, b: &Visibility) -> bool {
    // 克隆的 Visibility 内是 Arc：共享同一隐藏集时只比较地址，不做整表深比较。
    a.hides_geometry() == b.hides_geometry()
        && (std::ptr::eq(a.hidden_ids(), b.hidden_ids()) || a.hidden_ids() == b.hidden_ids())
}

/// 显隐变化会让整张表与遮挡关系失效，不能当作只移动框的增量更新。
pub(super) fn mask_changed(old: Option<&Visibility>, new: Option<&Visibility>) -> bool {
    match (old, new) {
        // 同一份共享快照（Arc 相同）直接判定未变。
        (Some(a), Some(b)) if a.same_snapshot(b) => false,
        (Some(a), Some(b)) => !same_mask(a, b),
        (None, Some(b)) => b.hides_geometry(),
        (Some(a), None) => a.hides_geometry(),
        (None, None) => false,
    }
}

impl Mesh {
    /// 封口已完成几何截交，直接引用空裁剪表；不能把参数绑到可共享的贴图上。
    pub(super) fn bind_cutouts(
        &mut self,
        device: &w::Device,
        preview: &Preview,
        cutouts: &[[f32; 2]],
    ) -> Result<()> {
        let data = bytemuck::cast_slice(cutouts);
        let limits = device.limits();
        ensure!(
            data.len() as u64
                <= limits
                    .max_storage_buffer_binding_size
                    .min(limits.max_buffer_size),
            "封口透明裁切表超过设备缓冲区上限"
        );
        self.visibility.binding = Some(Binding::new(
            device,
            &preview.pipeline,
            preview.unrestricted.buffers.clone(),
            storage(device, data),
        ));
        Ok(())
    }

    /// 静帧只比较快照身份；移动框时保留槽映射，仅上传有变化的表。
    pub fn sync_visibility(
        &mut self,
        device: &w::Device,
        queue: &w::Queue,
        preview: &Preview,
        snapshot: Option<&Visibility>,
        mut changed: impl FnMut(Affected),
    ) -> Result<()> {
        let snapshot = tracked(snapshot);
        let mask_diff = mask_changed(self.visibility.snapshot.as_ref(), snapshot);
        match (self.visibility.snapshot.as_ref(), snapshot) {
            (None, None) => return Ok(()),
            (Some(old), Some(new)) if old.same_snapshot(new) => return Ok(()),
            (Some(old), Some(new)) if !mask_diff && old.same_filters(new) => {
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
        if mask_diff {
            // 隐藏集改变会改变可见槽位与遮挡关系，描边和范围遮罩按整层失效处理。
            changed(Affected::All);
        } else if self.slots.len() > 1 && old.table.spans.len() <= 1 && table.spans.len() <= 1 {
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
        if table.refs.is_empty() && !table.hides() {
            old.binding = None;
        } else if let Some(binding) = &old.binding
            && binding
                .buffers
                .iter()
                .zip(data)
                .all(|(buf, bytes)| buf.size() == bytes.len().max(4) as u64)
        {
            for ((buf, before), after) in binding.buffers.iter().zip(old.table.data()).zip(data) {
                if before != after {
                    queue.write_buffer(buf, 0, after);
                }
            }
        } else {
            old.binding = Some(Binding::new(
                device,
                &preview.pipeline,
                data.map(|contents| storage(device, contents)),
                preview.unrestricted.cutouts.clone(),
            ));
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
