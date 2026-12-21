//! 每批实例只维护一份可见性表。选区和材质不参与生成，也不改变实例编号。
use super::{Mesh, Preview};
use crate::clipping::Visibility;
use anyhow::{Result, ensure};
use bevy_ecs::entity::Entity;
use wgpu::{self as w, util::DeviceExt};

type Rows = [[f32; 4]; 6];

/// 所有实例共用同一组框时，不展开一份十万项的变化清单。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Affected {
    All,
    Instance(Entity),
}

#[derive(Default)]
struct Table {
    spans: Vec<[u32; 2]>,
    refs: Vec<u32>,
    rows: Vec<Rows>,
}

impl Table {
    fn build(mesh: &Mesh, snapshot: &Visibility, limit: usize) -> Result<Self> {
        let boxes = snapshot.boxes();
        let shared = boxes.iter().all(|b| b.unrestricted());
        let n = if shared { 1 } else { mesh.slots.len() };
        ensure!(
            n <= limit / 8 && boxes.len() <= limit / size_of::<Rows>(),
            "裁剪数据超出显卡单缓冲上限"
        );
        let mut table = Self {
            spans: vec![[0, 0]; n],
            refs: Vec::new(),
            rows: boxes.iter().map(|b| b.rows()).collect(),
        };
        if shared {
            table.refs.extend(0..boxes.len() as u32);
            table.spans[0][1] = boxes.len() as u32;
            return Ok(table);
        }
        // 槽按上传次序索引；不按批次或选区重新编号，任意实例段共用同一表。
        for (&id, &(slot, _)) in &mesh.slots {
            let start = table.refs.len() as u32;
            for (i, b) in boxes.iter().enumerate() {
                if b.applies(id) {
                    ensure!(
                        table.refs.len() < limit / 4,
                        "实例裁剪引用超出显卡单缓冲上限"
                    );
                    table.refs.push(i as u32);
                }
            }
            table.spans[slot] = [start, table.refs.len() as u32];
        }
        Ok(table)
    }

    fn at(&self, slot: usize) -> impl Iterator<Item = &Rows> {
        let [a, b] = self
            .spans
            .get(slot.min(self.spans.len().saturating_sub(1)))
            .copied()
            .unwrap_or_default();
        self.refs[a as usize..b as usize]
            .iter()
            .map(|&i| &self.rows[i as usize])
    }

    fn data(&self) -> [&[u8]; 3] {
        [
            bytemuck::cast_slice(&self.spans),
            bytemuck::cast_slice(&self.refs),
            bytemuck::cast_slice(&self.rows),
        ]
    }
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
            (Some(old), Some(new))
                if old.boxes().len() == new.boxes().len()
                    && old
                        .boxes()
                        .iter()
                        .zip(new.boxes())
                        .all(|(a, b)| a.same_filter(b)) =>
            {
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
            .min(limits.max_storage_buffer_binding_size as u64)
            .min(u32::MAX as u64);
        let table = match snapshot {
            Some(s) => Table::build(self, s, limit as usize)?,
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
