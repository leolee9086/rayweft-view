//! 在下一次积分覆盖工作缓冲之前提取中心首击；静态插件不借用动态帧的速度。
use super::sheet::{Sheet, Writer};
use super::*;

pub(crate) struct Capture {
    writer: Writer,
    pipeline: w::ComputePipeline,
    params: w::Buffer,
    distance: w::Buffer,
    staging: w::Buffer,
}

impl Capture {
    pub fn new(
        core: &LiveCore,
        full: [u32; 2],
        schedule: &Schedule,
        scratch: &Path,
    ) -> Result<Self> {
        let file = tempfile::tempfile_in(scratch).context("无法建立静态引导文件")?;
        let writer = Writer::new(file, full, schedule)?;
        let bytes = writer.max_bytes();
        let d = &core.g.device;
        let pipeline = rayweft_view::device::pipelines(&core.g).build(|device, cache| {
            let module = device.create_shader_module(w::ShaderModuleDescriptor {
                label: Some("静态首击"),
                source: w::ShaderSource::Wgsl(include_str!("first.wgsl").into()),
            });
            device.create_compute_pipeline(&w::ComputePipelineDescriptor {
                label: Some("静态首击"),
                module: &module,
                layout: None,
                entry_point: Some("capture"),
                compilation_options: Default::default(),
                cache,
            })
        });
        let params = buffer(d, "首击采集区域", 32, w::BufferUsages::UNIFORM);
        let distance = buffer(
            d,
            "首击距离",
            bytes,
            w::BufferUsages::STORAGE | w::BufferUsages::COPY_SRC,
        );
        Ok(Self {
            writer,
            pipeline,
            params,
            distance,
            staging: pixels::staging(d, bytes),
        })
    }

    pub fn save(&mut self, core: &LiveCore, schedule: &Schedule, completed: u64) -> Result<()> {
        let slot = self.writer.next(completed)?;
        let [x, y] = slot.spans;
        let [width, height] = [x.end - x.start, y.end - y.start];
        let [pitch, rows] = schedule.work;
        let first = &core.targets.kernel.first;
        ensure!(
            first.size >= byte_count([pitch, rows], 32),
            "静态增强缺少完整首击记录"
        );
        let (d, q) = (&core.g.device, &core.g.queue);
        let params = [
            x.start - x.origin,
            y.start - y.origin,
            width,
            height,
            pitch,
            0,
            0,
            0,
        ];
        q.write_buffer(&self.params, 0, bytemuck::cast_slice(&params));
        let mut binding = 0..;
        let entries = [
            self.params.as_entire_binding(),
            first.binding(),
            self.distance.as_entire_binding(),
        ]
        .map(|resource| w::BindGroupEntry {
            binding: binding.next().unwrap(),
            resource,
        });
        let group = d.create_bind_group(&w::BindGroupDescriptor {
            label: Some("首击距离"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut e = d.create_command_encoder(&Default::default());
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(&self.pipeline);
            p.set_bind_group(0, &group, &[]);
            p.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }
        pixels::transfer(
            d,
            q,
            e,
            &self.distance,
            &self.staging,
            byte_count([width, height], 4),
            |bytes| slot.append(bytes),
        )
    }

    pub(super) fn finish(self) -> Result<Sheet> {
        self.writer.finish()
    }
}
