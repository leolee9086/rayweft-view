//! 只在显式诊断任务中读取世界缓存。绑定当前工作窗的缓冲区，不保留旧窗的绑定。
//! 记录的是归并后的键和值，不是本帧提交数；短校验标签也不是世界空间坐标。
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};
use threert_render::{
    gpu::{CACHE_SIZE, Gpu},
    live::LiveCore,
};
use wgpu as w;

mod queue;

// 按字读取，保留零的符号等位差。两份源均为只读 STORAGE，没有 COPY_SRC。
const COPY: &str = r#"
@group(0) @binding(0) var<storage, read> keys: array<u32>;
@group(0) @binding(1) var<storage, read> values: array<u32>;
@group(0) @binding(2) var<storage, read_write> packed: array<u32>;
@compute @workgroup_size(128)
fn snapshot(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&keys)) { return; }
    packed[i * 9u] = keys[i];
    for (var j = 0u; j < 8u; j++) {
        packed[i * 9u + j + 1u] = values[i * 8u + j];
    }
}
"#;

// ThreeRT cache_val[2i] = 总辐照度/π 和历史权重，下一项为间接部分和年龄/近邻编码。
// 用整数表示键和两个 vec4，比较时不做任何浮点转换或阈值处理。
type Slot = [u32; 9];
const BYTES: u64 = CACHE_SIZE * size_of::<Slot>() as u64;

pub(crate) fn validate(core: &LiveCore) -> Result<()> {
    ensure!(core.has_film_cache(), "缓存检查需要启用辐亮度缓存");
    ensure!(!core.g.merged, "缓存检查需要分离式 GPU 缓冲区布局");
    let limits = core.g.device.limits();
    ensure!(
        BYTES <= limits.max_buffer_size && BYTES <= limits.max_storage_buffer_binding_size,
        "缓存检查中转缓冲区超出设备限制"
    );
    Ok(())
}

struct Reader {
    pipeline: w::ComputePipeline,
    packed: w::Buffer,
    readback: w::Buffer,
}

impl Reader {
    fn new(gpu: &Gpu) -> Self {
        let d = &gpu.device;
        let shader = d.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("read resolved cache words"),
            source: w::ShaderSource::Wgsl(COPY.into()),
        });
        let pipeline = rayweft_view::device::pipelines(gpu).build(|d, cache| {
            d.create_compute_pipeline(&w::ComputePipelineDescriptor {
                label: Some("cache audit"),
                layout: None,
                module: &shader,
                entry_point: Some("snapshot"),
                compilation_options: Default::default(),
                cache,
            })
        });
        let buffer = |label, usage| {
            d.create_buffer(&w::BufferDescriptor {
                label: Some(label),
                size: BYTES,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            pipeline,
            packed: buffer(
                "cache audit copy",
                w::BufferUsages::STORAGE | w::BufferUsages::COPY_SRC,
            ),
            readback: buffer(
                "cache audit readback",
                w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
            ),
        }
    }

    fn read(&self, core: &LiveCore) -> Result<Vec<Slot>> {
        let d = &core.g.device;
        let cache = &core.targets.kernel.cache;
        // resize 可以更换资源。每次校验实际长度并重新绑定，避免读回已废弃的先导缓冲区。
        ensure!(
            cache.keys.size == CACHE_SIZE * 4 && cache.val.size == CACHE_SIZE * 32,
            "辐亮度缓存尺寸与检查格式不符"
        );
        let group = d.create_bind_group(&w::BindGroupDescriptor {
            label: Some("current resolved cache"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: cache.keys.binding(),
                },
                w::BindGroupEntry {
                    binding: 1,
                    resource: cache.val.binding(),
                },
                w::BindGroupEntry {
                    binding: 2,
                    resource: self.packed.as_entire_binding(),
                },
            ],
        });
        self.copy_words(
            &core.g,
            &self.pipeline,
            &group,
            CACHE_SIZE as u32,
            BYTES,
            |bytes| {
                bytemuck::try_cast_slice::<u8, Slot>(bytes)
                    .map(|s| s.iter().map(|v| v.map(u32::from_le)).collect())
                    .map_err(|e| anyhow::anyhow!("缓存回读布局异常：{e:?}"))
            },
        )
    }

    // 先导队列和缓存快照串行借用同一对中转缓冲区。消费完成（或解析失败）即解除映射。
    fn copy_words<T>(
        &self,
        gpu: &Gpu,
        pipeline: &w::ComputePipeline,
        group: &w::BindGroup,
        invocations: u32,
        bytes: u64,
        consume: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<T> {
        ensure!(bytes <= BYTES && bytes != 0, "检查回读超出中转范围");
        let d = &gpu.device;
        let mut e = d.create_command_encoder(&Default::default());
        {
            let mut pass = e.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(invocations.div_ceil(128), 1, 1);
        }
        e.copy_buffer_to_buffer(&self.packed, 0, &self.readback, 0, bytes);
        gpu.queue.submit([e.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        let slice = self.readback.slice(..bytes);
        slice.map_async(w::MapMode::Read, move |s| {
            let _ = tx.send(s);
        });
        d.poll(w::PollType::wait_indefinitely())?;
        rx.recv()??;
        let result = match slice.get_mapped_range() {
            Ok(view) => consume(&view),
            Err(e) => Err(e.into()),
        };
        self.readback.unmap();
        result
    }
}

// RWCAUD01：小端，头部后只省略九个字全零的槽。即使键为空，也保留非零残值。
fn write_snapshot(dir: &Path, file: &str, slots: &[Slot]) -> Result<Value> {
    let mut out = BufWriter::new(File::create_new(dir.join(file))?);
    out.write_all(b"RWCAUD01")?;
    out.write_all(&u32::try_from(slots.len())?.to_le_bytes())?;
    out.write_all(&10u32.to_le_bytes())?;
    let mut history = BTreeMap::<u32, u32>::new();
    let mut occupied = 0usize;
    let mut records = 0usize;
    for (i, slot) in slots.iter().enumerate() {
        if *slot == [0; 9] {
            continue;
        }
        ensure!(
            slot[1..].iter().all(|&x| f32::from_bits(x).is_finite()),
            "缓存槽 {i} 含非有限归并值"
        );
        if slot[0] != 0 {
            let weight = f32::from_bits(slot[4]).floor();
            ensure!(
                (0.0..4294967296.0).contains(&weight),
                "缓存槽 {i} 历史权重无效"
            );
            *history.entry(weight as u32).or_default() += 1;
            occupied += 1;
        }
        out.write_all(&(i as u32).to_le_bytes())?;
        for word in slot {
            out.write_all(&word.to_le_bytes())?;
        }
        records += 1;
    }
    out.flush()?;
    Ok(json!({"file":file, "records":records, "occupied":occupied, "history":history}))
}

fn compare(pilot: &[Slot], current: &[Slot]) -> Result<Value> {
    ensure!(pilot.len() == current.len(), "缓存槽数在生产阶段改变");
    let (mut changed, mut occupancy, mut keys, mut values, mut same_key_values) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    for (a, b) in pilot.iter().zip(current) {
        if a == b {
            continue;
        }
        changed += 1;
        occupancy += usize::from((a[0] == 0) != (b[0] == 0));
        keys += usize::from(a[0] != b[0]);
        if a[1..] != b[1..] {
            values += 1;
            same_key_values += usize::from(a[0] != 0 && a[0] == b[0]);
        }
    }
    Ok(
        json!({"equal":changed == 0, "changed_slots":changed, "changed_occupancy":occupancy,
        "changed_keys":keys, "changed_values":values, "same_key_changed_values":same_key_values}),
    )
}

pub(crate) struct Audit {
    reader: Reader,
    pilot: Vec<Slot>,
    summary: Value,
    queue: Option<Value>,
    passes: Vec<Value>,
}

impl Audit {
    pub(crate) fn begin(
        core: &LiveCore,
        dir: &Path,
        last_frame: Option<([u32; 2], u32)>,
    ) -> Result<Self> {
        let reader = Reader::new(&core.g);
        let pilot = reader.read(core)?;
        let summary = write_snapshot(dir, "cache-pilot.bin", &pilot)?;
        Ok(Self {
            queue: last_frame
                .map(|(size, frame)| queue::capture(&reader, core, dir, size, frame))
                .transpose()?,
            reader,
            pilot,
            summary,
            passes: Vec::new(),
        })
    }

    pub(crate) fn after_pass(&mut self, core: &LiveCore, dir: &Path, image: &str) -> Result<()> {
        let now = self.reader.read(core)?;
        let file = format!("cache-pass-{}.bin", self.passes.len() + 1);
        let snapshot = write_snapshot(dir, &file, &now)?;
        let delta = compare(&self.pilot, &now)?;
        self.passes
            .push(json!({"image":image, "snapshot":snapshot, "vs_pilot":delta}));
        Ok(())
    }

    pub(crate) fn finish(self) -> Value {
        let mut audit = json!({"format":"RWCAUD01", "slots":self.pilot.len(), "pilot":self.summary, "passes":self.passes});
        if let Some(queue) = self.queue {
            audit["queue"] = queue;
        }
        audit
    }
}

#[cfg(test)]
#[path = "../tests/unit/cache_audit.rs"]
mod tests;
