//! 在下一次积分覆盖工作缓冲之前提取中心首击；静态插件不借用动态帧的速度。
use super::*;
use crate::render_session::windows::{Span, spans};
use std::io::Write;

pub(crate) struct Capture {
    axes: [Vec<Span>; 2],
    pipeline: w::ComputePipeline,
    params: w::Buffer,
    distance: w::Buffer,
    staging: w::Buffer,
    rows: File,
}

impl Capture {
    pub fn new(
        core: &LiveCore,
        full: [u32; 2],
        schedule: &Schedule,
        scratch: &Path,
    ) -> Result<Self> {
        let axes = [spans(full[0], 0, schedule)?, spans(full[1], 1, schedule)?];
        let max = axes
            .each_ref()
            .map(|axis| axis.iter().map(|s| s.end - s.start).max().unwrap());
        let bytes = byte_count(max, 4);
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
            axes,
            pipeline,
            params,
            distance,
            staging: pixels::staging(d, bytes),
            rows: tempfile::tempfile_in(scratch).context("无法建立静态引导文件")?,
        })
    }

    pub fn save(&mut self, core: &LiveCore, schedule: &Schedule, completed: u64) -> Result<()> {
        let [xs, ys] = &self.axes;
        // completed 从 1 起；与 ThreeRT 行优先、整体逆序的提交次序一致。
        let i = if schedule.reverse {
            xs.len() * ys.len() - completed as usize
        } else {
            completed as usize - 1
        };
        let x = xs[i % xs.len()];
        let y = ys[i / xs.len()];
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
        let full_width = xs.last().unwrap().end;
        pixels::transfer(
            d,
            q,
            e,
            &self.distance,
            &self.staging,
            byte_count([width, height], 4),
            |bytes| {
                for (row, data) in bytes.chunks_exact(width as usize * 4).enumerate() {
                    self.rows.seek(SeekFrom::Start(offset(
                        full_width,
                        x.start,
                        y.start + row as u32,
                        4,
                    )))?;
                    self.rows.write_all(data)?;
                }
                Ok(())
            },
        )
    }

    pub fn finish(self) -> File {
        self.rows
    }
}
