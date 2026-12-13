//! 输入转换随 ThreeRT 提交；独立录制推理便于失败时丢弃整段原生命令，保留原图。
use crate::{
    inputs::Images,
    native::{Frame, Session},
};
use anyhow::{Context, Result};
use rayweft_render_device_api::{FramePass, Sources};
use std::{collections::VecDeque, path::PathBuf};
use wgpu::{self as w, hal::api::Vulkan};

/// 在同一设备上覆盖首次分配、连续帧、奇数尺寸和尺寸变化。仅用于集成测试。
/// # Safety
/// session 必须完成 probe 且未绑定模型，d 和 q 必须是该会话独占的设备与队列。
pub unsafe fn check_interop(session: &Session, d: &w::Device, q: &w::Queue) -> Result<()> {
    for size in [[17, 9], [129, 67]] {
        let t = Targets::new(d, size);
        let out = &t.images.output;
        let read = d.create_buffer(&w::BufferDescriptor {
            label: Some("NR self-test readback"),
            size: t.display.size(),
            usage: w::BufferUsages::MAP_READ | w::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut init = d.create_command_encoder(&Default::default());
        t.images.initialize_output(&mut init);
        init.transition_resources(
            std::iter::empty(),
            std::iter::once(w::TextureTransition {
                texture: out,
                selector: None,
                state: w::TextureUses::RESOURCE,
            }),
        );
        q.submit([init.finish()]);
        for rgba in [[19u8, 113, 249, 255], [202, 38, 71, 255], [81, 0, 255, 255]] {
            let mut e = d.create_command_encoder(&Default::default());

            unsafe {
                let image = out.as_hal::<Vulkan>().context("Vulkan image")?.raw_handle();
                e.as_hal_mut::<Vulkan, _, _>(|cmd| {
                    session.test_transfer(
                        cmd.context("Vulkan command")?.raw_handle(),
                        image,
                        u32::from_le_bytes(rgba),
                    )
                })?;
            }
            // wgpu 30 禁止在同一编码器混用 HAL 与高层命令。纹理已由输入阶段转成只读。
            let raw = e.finish();
            let mut e = d.create_command_encoder(&Default::default());
            t.convert(&mut e);
            e.copy_buffer_to_buffer(&t.display, 0, &read, 0, t.display.size());
            q.submit([raw, e.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            read.slice(..).map_async(w::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            d.poll(w::PollType::wait_indefinitely())?;
            rx.recv()??;
            let expected = [rgba[2], rgba[1], rgba[0], rgba[3]];
            {
                let bytes = read.slice(..).get_mapped_range()?;
                anyhow::ensure!(
                    bytes.chunks_exact(4).all(|pixel| pixel == expected),
                    "{size:?} 期望 BGRA {expected:?}，首像素 {:?}",
                    &bytes[..4]
                );
            }
            read.unmap();
        }
    }
    Ok(())
}
pub fn new() -> Box<dyn FramePass> {
    Box::new(Pass::default())
}
#[derive(Default)]
struct Pass {
    // 会话持有纹理视图，必须先于纹理析构。
    session: Option<Session>,
    targets: Option<Targets>,
    flight: VecDeque<w::SubmissionIndex>,
    device: Option<w::Device>,
    reset: bool,
    ready: bool,
}
struct Targets {
    images: Images,
    display: w::Buffer,
    pipeline: w::ComputePipeline,
    group: w::BindGroup,
}
impl Targets {
    fn convert(&self, e: &mut w::CommandEncoder) {
        let mut pass = e.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(
            self.images.output.width().div_ceil(8),
            self.images.output.height().div_ceil(8),
            1,
        );
    }
    fn new(d: &w::Device, size: [u32; 2]) -> Self {
        let images = Images::new(d, size);
        let display = d.create_buffer(&w::BufferDescriptor {
            label: Some("NR BGRA"),
            size: u64::from(size[0]) * u64::from(size[1]) * 4,
            usage: w::BufferUsages::STORAGE | w::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let module = d.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("NR output"),
            source: w::ShaderSource::Wgsl(include_str!("output.wgsl").into()),
        });
        let pipeline = d.create_compute_pipeline(&w::ComputePipelineDescriptor {
            label: Some("NR output"),
            module: &module,
            layout: None,
            entry_point: Some("present"),
            compilation_options: Default::default(),
            cache: None,
        });
        let view = images.output.create_view(&Default::default());
        let group = d.create_bind_group(&w::BindGroupDescriptor {
            label: Some("NR output"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: w::BindingResource::TextureView(&view),
                },
                w::BindGroupEntry {
                    binding: 1,
                    resource: display.as_entire_binding(),
                },
            ],
        });
        Self {
            images,
            display,
            pipeline,
            group,
        }
    }
}
impl Drop for Pass {
    fn drop(&mut self) {
        if let Some(d) = &self.device {
            let _ = d.poll(w::PollType::wait_indefinitely());
        }
    }
}
impl FramePass for Pass {
    fn suspend(&mut self) {
        // 保留权重、管线与完成序号，恢复后的第一帧不采样暂停前的历史。
        self.reset = true;
        self.ready = false;
    }
    fn prepare(&mut self, d: &w::Device, size: [u32; 2]) -> Result<()> {
        if self
            .targets
            .as_ref()
            .is_some_and(|t| [t.images.hdr.width(), t.images.hdr.height()] == size)
        {
            return Ok(());
        }
        self.ready = false;
        d.poll(w::PollType::wait_indefinitely())?;
        self.flight.clear();
        self.device = Some(d.clone());
        if std::env::var("RAYWEFT_NR_INPUT_PROBE").as_deref() != Ok("1") {
            let dir = PathBuf::from(
                std::env::var_os("RAYWEFT_NR_RUNTIME").context("未配置 RAYWEFT_NR_RUNTIME")?,
            );
            let model = PathBuf::from(
                std::env::var_os("RAYWEFT_NR_MODEL").context("未配置 RAYWEFT_NR_MODEL")?,
            );
            if self.session.is_none() {
                crate::model::verify(&model)?;
            }
            // 仅在渲染线程的设备空闲边界初始化。模型目录与 DLL 由本机配置指定。
            unsafe {
                if self.session.is_none() {
                    self.session = Some(Session::open(d, &dir)?);
                }
                self.session
                    .as_mut()
                    .unwrap()
                    .prepare(&model, size[0], size[1])?;
            }
        }
        self.targets = Some(Targets::new(d, size));
        self.reset = true;
        eprintln!("nr_targets={size:?} inference={}", self.session.is_some());
        Ok(())
    }
    fn encode(
        &mut self,
        d: &w::Device,
        q: &w::Queue,
        e: &mut w::CommandEncoder,
        source: Sources<'_>,
        reset: bool,
    ) -> Result<()> {
        if !self.ready && self.session.is_some() {
            self.targets
                .as_ref()
                .context("未准备帧资源")?
                .images
                .initialize_output(e);
        }
        self.reset |= reset;
        self.targets
            .as_ref()
            .context("未准备帧资源")?
            .images
            .encode(d, q, e, source);
        Ok(())
    }
    fn submit(&mut self, d: &w::Device, q: &w::Queue) -> Result<Option<&w::Buffer>> {
        let Some(session) = self.session.as_mut() else {
            return Ok(None);
        };
        let t = self.targets.as_ref().context("未准备帧资源")?;
        if self.flight.len() >= 2 {
            d.poll(w::PollType::Wait {
                submission_index: self.flight.pop_front(),
                timeout: None,
            })?;
        }
        let mut e = d.create_command_encoder(&Default::default());
        let i = &t.images;

        // 持久图像由本实例保活；不在 HAL 回调内重入 wgpu，原生代码恢复原布局。
        unsafe {
            let image = |t: &w::Texture| -> Result<_> {
                Ok(t.as_hal::<Vulkan>()
                    .context("缺少 Vulkan 图像")?
                    .raw_handle())
            };
            let frame = Frame {
                hdr: image(&i.hdr)?,
                motion: image(&i.motion)?,
                output: image(&i.output)?,
                sky: [
                    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                ],
                intensity: 1.,
                reset: self.reset,
            };
            e.as_hal_mut::<Vulkan, _, _>(|cmd| {
                session.record(cmd.context("缺少 Vulkan 命令缓冲")?.raw_handle(), &frame)
            })?;
        }
        // wgpu 30 禁止在同一编码器混用 HAL 与高层命令。纹理已由输入阶段转成只读。
        let raw = e.finish();
        let mut e = d.create_command_encoder(&Default::default());
        t.convert(&mut e);
        self.flight.push_back(q.submit([raw, e.finish()]));
        session.finish(true);
        self.reset = false;
        self.ready = true;
        Ok(Some(&t.display))
    }
    fn output(&self) -> Option<&w::Buffer> {
        self.targets
            .as_ref()
            .filter(|_| self.ready)
            .map(|t| &t.display)
    }
}
