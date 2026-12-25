//! 对同一队列上的易变工作缓冲作一次 GPU 快照，显示过程没有 GPU → CPU 同步。
use anyhow::{Context, Result, ensure};
use wgpu as w;

pub(super) struct Pixels {
    pub(super) display: w::Buffer,
    pub(super) linear: Option<w::Buffer>,
    pub(super) disk: Option<super::disk::Disk>,
}

fn target(device: &w::Device, label: &str, size: u64, usage: w::BufferUsages) -> w::Buffer {
    device.create_buffer(&w::BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | w::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Pixels {
    pub(super) fn allocate(d: &w::Device, [w, h]: [u32; 2], hdr: bool) -> Self {
        let bytes = u64::from(w) * u64::from(h) * 4;
        Self {
            disk: None,
            display: target(
                d,
                "成片 · BGRA8",
                bytes,
                w::BufferUsages::STORAGE | w::BufferUsages::COPY_SRC,
            ),
            linear: hdr
                .then(|| target(d, "成片 · 重建后线性", 4 * bytes, w::BufferUsages::COPY_SRC)),
        }
    }

    pub(super) fn freeze_display(
        &self,
        encoder: &mut w::CommandEncoder,
        src: &w::Buffer,
    ) -> Result<()> {
        ensure!(
            src.size() == self.display.size() && src.usage().contains(w::BufferUsages::COPY_SRC),
            "没有本帧完整的显示缓冲"
        );
        encoder.copy_buffer_to_buffer(src, 0, &self.display, 0, src.size());
        Ok(())
    }

    pub(super) fn freeze_native(
        &self,
        encoder: &mut w::CommandEncoder,
        frame: &threert_render::live::SceneFrame<'_>,
    ) -> Result<()> {
        let w::BindingResource::Buffer(binding) = &frame.radiance else {
            anyhow::bail!("重建结果没有绑定线性缓冲");
        };
        let dst = self.linear.as_ref().context("没有分配线性快照")?;
        let size = binding
            .size
            .map_or(binding.buffer.size() - binding.offset, |n| n.get());
        ensure!(
            size >= dst.size() && binding.buffer.usage().contains(w::BufferUsages::COPY_SRC),
            "重建缓冲不能读回完整画幅"
        );
        // fa 可以是大池中的一段。绝不能把大池的起点当成本帧起点。
        encoder.copy_buffer_to_buffer(binding.buffer, binding.offset, dst, 0, dst.size());
        self.freeze_display(encoder, frame.display)
    }
}

// 读回可在窗口释放、提交下一任务或重建工作区之后进行。这里只读锁定的版本。
pub(super) fn read<T>(
    d: &w::Device,
    q: &w::Queue,
    src: &w::Buffer,
    f: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<T> {
    let staging = staging(d, src.size());
    let encoder = d.create_command_encoder(&Default::default());
    transfer(d, q, encoder, src, &staging, src.size(), f)
}

pub(super) fn staging(d: &w::Device, bytes: u64) -> w::Buffer {
    target(d, "成片读回", bytes, w::BufferUsages::MAP_READ)
}

/// 提交采集与复制，仅读取当前矩形。消费完毕解除映射，同一暂存可服务下一窗。
pub(super) fn transfer<T>(
    d: &w::Device,
    q: &w::Queue,
    mut encoder: w::CommandEncoder,
    src: &w::Buffer,
    staging: &w::Buffer,
    bytes: u64,
    f: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<T> {
    encoder.copy_buffer_to_buffer(src, 0, staging, 0, bytes);
    let submission = q.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    staging
        .slice(..)
        .map_async(w::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    d.poll(w::PollType::Wait {
        submission_index: Some(submission),
        timeout: None,
    })?;
    rx.recv()??;
    let result = {
        let mapped = staging.slice(..).get_mapped_range()?;
        f(&mapped[..bytes as usize])
    };
    staging.unmap();
    result
}
