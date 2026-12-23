//! 只读最后一次先导样本留给 finish 的记录。顺序是主路径的入队顺序，不代表线程执行先后。
//! 每次重新追踪会清计数；在先导冻结后、第一次生产 resize 前读完。
use super::{BYTES, Reader};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};
use threert_render::{gpu::DEFERRED_BYTES, live::LiveCore};
use wgpu as w;

const FILE: &str = "cache-queue.bin";
const WORDS: u32 = 24;
const PAGE: u32 = (BYTES / DEFERRED_BYTES) as u32;
const _: () = assert!(DEFERRED_BYTES == WORDS as u64 * 4 && PAGE > 0);

// 第一次只读计数。其后按有效记录范围分批传回六个 vec4，绝不导出闲置的旧记录。
const COPY: &str = r#"
@group(0) @binding(0) var<storage, read> source: array<vec4<u32>>;
@group(0) @binding(1) var<storage, read_write> target_words: array<vec4<u32>>;
@group(0) @binding(2) var<uniform> span: vec2<u32>;
@compute @workgroup_size(128)
fn copy_queue(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < span.y) { target_words[i] = source[span.x + i]; }
}
"#;

struct Records {
    seen: Vec<bool>,
    training: u32,
    output: u32,
    written: u32,
}

impl Records {
    fn new(size: [u32; 2], count: u32, capacity: u64) -> Result<Self> {
        let pixels = size[0].checked_mul(size[1]).context("先导像素数溢出")?;
        ensure!(
            pixels > 0 && count <= pixels && u64::from(count) <= capacity,
            "先导队列计数 {count} 超出像素数 {pixels} 或记录容量 {capacity}"
        );
        Ok(Self {
            seen: vec![false; pixels as usize],
            training: 0,
            output: 0,
            written: 0,
        })
    }

    fn page(&mut self, bytes: &[u8], out: &mut impl Write) -> Result<()> {
        let (records, tail) = bytes.as_chunks::<{ DEFERRED_BYTES as usize }>();
        ensure!(tail.is_empty(), "先导队列记录不完整");
        for record in records {
            let pixel = u32::from_le_bytes(record[..4].try_into()?);
            let flags = u32::from_le_bytes(record[4..8].try_into()?);
            let seen = self
                .seen
                .get_mut(pixel as usize)
                .context("先导队列像素越界")?;
            ensure!(!*seen, "先导队列像素 {pixel} 重复");
            *seen = true;
            // 只要训练或需要回填就会入队；两者可以同时成立。冷像素不能靠 DF_OUT 单独判定。
            ensure!(flags & 3 != 0, "先导队列记录缺少训练或回填标志");
            self.training += flags & 1;
            self.output += (flags >> 1) & 1;
        }
        out.write_all(bytes)?;
        self.written += records.len() as u32;
        Ok(())
    }
}

pub(super) fn capture(
    reader: &Reader,
    core: &LiveCore,
    dir: &Path,
    size: [u32; 2],
    frame: u32,
) -> Result<Value> {
    let gpu = &core.g;
    let d = &gpu.device;
    let source = core
        .targets
        .kernel
        .deferred
        .as_ref()
        .context("未提供先导延迟队列")?;
    let length = source.size.checked_sub(16).context("先导队列缺少计数区")?;
    ensure!(length.is_multiple_of(DEFERRED_BYTES), "先导队列布局不符");
    let shader = d.create_shader_module(w::ShaderModuleDescriptor {
        label: Some("read pilot queue words"),
        source: w::ShaderSource::Wgsl(COPY.into()),
    });
    let pipeline = rayweft_view::device::pipelines(gpu).build(|d, cache| {
        d.create_compute_pipeline(&w::ComputePipelineDescriptor {
            label: Some("pilot queue audit"),
            layout: None,
            module: &shader,
            entry_point: Some("copy_queue"),
            compilation_options: Default::default(),
            cache,
        })
    });
    let span = d.create_buffer(&w::BufferDescriptor {
        label: Some("deferred word range"),
        size: 8,
        usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = d.create_bind_group(&w::BindGroupDescriptor {
        label: Some("last pilot queue"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            w::BindGroupEntry {
                binding: 0,
                resource: source.binding(),
            },
            w::BindGroupEntry {
                binding: 1,
                resource: reader.packed.as_entire_binding(),
            },
            w::BindGroupEntry {
                binding: 2,
                resource: span.as_entire_binding(),
            },
        ],
    });
    let range = |first: u32, count: u32| {
        gpu.queue.write_buffer(
            &span,
            0,
            bytemuck::bytes_of(&[first.to_le(), count.to_le()]),
        );
    };
    range(0, 1);
    let count = reader.copy_words(gpu, &pipeline, &group, 1, 16, |b| {
        Ok(u32::from_le_bytes(b[..4].try_into()?))
    })?;
    let mut records = Records::new(size, count, length / DEFERRED_BYTES)?;
    let mut out = BufWriter::new(File::create_new(dir.join(FILE))?);
    out.write_all(b"RWCQUE01")?;
    for field in [
        size[0],
        size[1],
        frame,
        u32::from(core.adaptive_cache),
        count,
        WORDS,
    ] {
        out.write_all(&field.to_le_bytes())?;
    }
    // 起始偏移 1 跳过 16 字节计数区。一次传输不超过快照中转容量，CPU 不持有整份队列。
    for first in (0..count).step_by(PAGE as usize) {
        let n = (count - first).min(PAGE);
        let vectors = n * (WORDS / 4);
        range(1 + first * (WORDS / 4), vectors);
        reader.copy_words(
            gpu,
            &pipeline,
            &group,
            vectors,
            u64::from(n) * DEFERRED_BYTES,
            |bytes| records.page(bytes, &mut out),
        )?;
    }
    ensure!(records.written == count, "先导队列写入条数不符");
    out.flush()?;
    Ok(
        json!({"file":FILE, "format":"RWCQUE01", "trace_size":size, "frame":frame,
        "adaptive":core.adaptive_cache, "records":count, "training":records.training,
        "needs_output":records.output}),
    )
}

#[cfg(test)]
#[path = "../../tests/unit/cache_queue.rs"]
mod tests;
