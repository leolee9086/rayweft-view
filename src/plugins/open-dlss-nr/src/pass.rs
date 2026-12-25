//! 输入转换随 ThreeRT 提交；独立录制推理便于失败时丢弃整段原生命令，保留原图。
use crate::{
    inputs::Images,
    native::{Frame, Session},
};
use anyhow::{Context, Result};
use rayweft_render_device_api::{FramePass, Pipelines, Sources};
use std::{collections::VecDeque, path::PathBuf};
use wgpu::{self as w, hal::api::Vulkan};

// output.wgsl 每个像素写一个 u32，按行紧排。只在互操作自检时读回，正常出图不经过这里。
fn check_bgra(size: [u32; 2], bytes: &[u8], expected: [u8; 4]) -> Result<()> {
    let [width, height] = size;
    let (pixels, tail) = bytes.as_chunks::<4>();
    anyhow::ensure!(
        tail.is_empty() && pixels.len() as u64 == u64::from(width) * u64::from(height),
        "{size:?} BGRA 回读长度不符：{} 字节",
        bytes.len()
    );
    if let Some(i) = pixels.iter().position(|pixel| *pixel != expected) {
        let width = width as usize;
        anyhow::bail!(
            "{size:?} 像素 ({}, {}) 期望 BGRA {expected:?}，实际 {:?}",
            i % width,
            i / width,
            pixels[i]
        );
    }
    Ok(())
}

/// 在同一设备上覆盖首次分配、连续帧、奇数尺寸和尺寸变化。仅用于集成测试。
/// # Safety
/// session 必须完成 probe 且未绑定模型，pipelines 和 q 必须是该会话独占的设备与队列。
pub unsafe fn check_interop(session: &Session, pipelines: &Pipelines, q: &w::Queue) -> Result<()> {
    let d = pipelines.device();
    for size in [[17, 9], [129, 67]] {
        let t = Targets::new(pipelines, size);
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
            let result = check_bgra(size, &read.slice(..).get_mapped_range()?, expected);
            read.unmap();
            result?;
        }
    }
    Ok(())
}
pub fn new() -> Box<dyn FramePass> {
    let mut pass = Box::<Pass>::default();
    pass.probe = std::env::var("RAYWEFT_NR_INPUT_PROBE").as_deref() == Ok("1");
    pass
}
#[derive(Default)]
struct Pass {
    probe: bool,
    // 会话持有纹理视图，必须先于纹理析构。
    session: Option<Session>,
    preparing: Option<Preparation>,
    downloading: Arc<AtomicBool>,
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    targets: Option<Targets>,
    flight: VecDeque<w::SubmissionIndex>,
    device: Option<w::Device>,
    reset: bool,
    film_origin: [u32; 2],
    ready: bool,
}
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
// 只在准备线程启动，退出或取消时回收子进程。安装器持有跨进程文件锁并原子发布。
fn install_model(
    dir: &std::path::Path,
    model: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<()> {
    use std::process::{Command, Stdio};
    let mut command = Command::new(dir.join("nr-install.exe"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .arg(model)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("启动模型安装器失败")?;
    while child.try_wait()?.is_none() {
        if cancel.load(Ordering::Acquire) {
            drop(child.stdin.take());
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let result = child.wait_with_output()?;
    anyhow::ensure!(
        result.status.success(),
        "模型安装失败：{}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(())
}
struct Preparation {
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    task: std::thread::JoinHandle<Result<Option<(Session, Targets)>>>,
}
struct Notify {
    done: Arc<AtomicBool>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}
impl Drop for Notify {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        if let Some(wake) = &self.wake {
            wake();
        }
    }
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
    fn new(pipelines: &Pipelines, size: [u32; 2]) -> Self {
        // 输入和呈现共用同一批次。下载权重、等待 GPU 期间不持有批次。
        pipelines.build(|d, cache| {
            let images = Images::new(d, cache, size);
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
                cache,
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
        })
    }
}
impl Drop for Pass {
    fn drop(&mut self) {
        // 退出时必须回收工作线程，不能让其与设备或 DLL 的析构竞态。
        if let Some(job) = self.preparing.take() {
            job.cancel.store(true, Ordering::Release);
            let _ = job.task.join();
        }
        if let (Some(d), Some(index)) = (&self.device, self.flight.pop_back()) {
            let _ = d.poll(w::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            });
        }
    }
}
impl FramePass for Pass {
    fn tile_spec(&self) -> Option<rayweft_render_device_api::TileSpec> {
        // 64 像素真实上下文 + 过渡区的一半，常规步长 768。
        (!self.probe).then_some(rayweft_render_device_api::TileSpec {
            limit: [960; 2],
            alignment: 8,
            halo: 64,
            blend: 64,
            guide: rayweft_render_device_api::TileGuide::FirstDistance,
        })
    }
    fn preparation_status(&self) -> Option<&'static str> {
        self.downloading
            .load(Ordering::Acquire)
            .then_some("首次启用：下载并校验模型（约 180 MiB）")
    }
    fn input_only(&self) -> bool {
        self.probe
    }
    fn pending(&self) -> bool {
        self.preparing.is_some()
    }
    fn set_waker(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake = Some(wake);
    }
    fn completed(&self) -> bool {
        self.preparing
            .as_ref()
            .is_some_and(|p| p.done.load(Ordering::Acquire))
    }
    fn suspend(&mut self) {
        if let Some(job) = &self.preparing {
            job.cancel.store(true, Ordering::Release);
        }
        // 保留权重、管线与完成序号，恢复后的第一帧不采样暂停前的历史。
        self.reset = true;
        self.ready = false;
    }
    fn prepare(&mut self, pipelines: &Pipelines, size: [u32; 2]) -> Result<()> {
        let d = pipelines.device();
        if self
            .targets
            .as_ref()
            .is_some_and(|t| [t.images.hdr.width(), t.images.hdr.height()] == size)
        {
            return Ok(());
        }
        self.ready = false;
        if !self.probe {
            if let Some(job) = &self.preparing {
                if !job.done.load(Ordering::Acquire) {
                    return Ok(());
                }
                let job = self.preparing.take().unwrap();
                let result = job
                    .task
                    .join()
                    .map_err(|_| anyhow::anyhow!("NR 准备线程异常"))?;
                if let Some((session, targets)) = result? {
                    let actual = [targets.images.hdr.width(), targets.images.hdr.height()];
                    self.session = Some(session);
                    self.targets = Some(targets);
                    self.reset = true;
                    if actual == size {
                        return Ok(());
                    }
                }
            }
            let dir = crate::runtime_dir().context("未安装 NR 运行库")?;
            let manual = std::env::var_os("RAYWEFT_NR_MODEL");
            let download = manual.is_none();
            let model = match manual {
                Some(path) => PathBuf::from(path),
                None => {
                    PathBuf::from(std::env::var_os("LOCALAPPDATA").context("缺少本地应用目录")?)
                        .join("Rayweft/Models/NR-310.8.0")
                }
            };
            let downloading = self.downloading.clone();
            self.device = Some(d.clone());
            let device = d.clone();
            let pipelines = pipelines.clone();
            let session = self.session.take();
            let previous = std::mem::take(&mut self.flight);
            let keep_alive = self.targets.take();
            let cancel = Arc::new(AtomicBool::new(false));
            let cancelled = cancel.clone();
            let done = Arc::new(AtomicBool::new(false));
            let notify = Notify {
                done: done.clone(),
                wake: self.wake.clone(),
            };
            let task = std::thread::Builder::new()
                .name("rayweft-nr-prepare".into())
                .spawn(move || {
                    let _notify = notify;
                    if let Some(index) = previous.back() {
                        device.poll(w::PollType::Wait {
                            submission_index: Some(index.clone()),
                            timeout: None,
                        })?;
                    }
                    // 保证借用图像的原生会话先析构。中途取消不能打断驱动调用，在资源边界检查。
                    let old_images = keep_alive;
                    let session = session;
                    if cancelled.load(Ordering::Acquire) {
                        return Ok(None);
                    }
                    let mut session = match session {
                        Some(s) => s,
                        None => {
                            if download && !model.join("manifest.json").is_file() {
                                downloading.store(true, Ordering::Release);
                                let result = install_model(&dir, &model, &cancelled);
                                downloading.store(false, Ordering::Release);
                                if cancelled.load(Ordering::Acquire) {
                                    return Ok(None);
                                }
                                result?;
                            }
                            anyhow::ensure!(
                                model.join("manifest.json").is_file(),
                                "缺少 NR 模型清单"
                            );
                            if cancelled.load(Ordering::Acquire) {
                                return Ok(None);
                            }
                            unsafe { Session::open(&device, &dir)? }
                        }
                    };
                    unsafe {
                        let result =
                            session.prepare_with_cancel(&model, size[0], size[1], &cancelled);
                        if cancelled.load(Ordering::Acquire) {
                            return Ok(None);
                        }
                        result?;
                    }
                    drop(old_images);
                    if cancelled.load(Ordering::Acquire) {
                        return Ok(None);
                    }
                    let targets = Targets::new(&pipelines, size);
                    session.signal_upload()?;
                    eprintln!("nr_targets={size:?} inference=true");
                    Ok(Some((session, targets)))
                })?;
            self.preparing = Some(Preparation { cancel, done, task });
            return Ok(());
        }
        self.device = Some(d.clone());
        self.targets = Some(Targets::new(pipelines, size));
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
        self.reset |= reset || source.tile.is_some();
        self.film_origin = source.film_origin;
        self.targets
            .as_mut()
            .context("未准备帧资源")?
            .images
            .encode(d, q, e, source, self.reset)?;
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
                film_origin: self.film_origin,
            };
            e.as_hal_mut::<Vulkan, _, _>(|cmd| {
                session.record(cmd.context("缺少 Vulkan 命令缓冲")?.raw_handle(), &frame)
            })?;
        }
        // wgpu 30 禁止在同一编码器混用 HAL 与高层命令。纹理已由输入阶段转成只读。
        let raw = e.finish();
        let mut e = d.create_command_encoder(&Default::default());
        t.convert(&mut e);
        session.publish(q)?;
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

#[cfg(test)]
mod tests {
    use super::check_bgra;

    #[test]
    fn readback_uses_the_entire_packed_image() {
        let bgra = [249, 113, 19, 255];
        let frame = [bgra; 7];
        let bytes = frame.as_flattened();
        check_bgra([3, 2], &bytes[..24], bgra).unwrap();
        // 各个完整像素的颜色都正确，只有长度能区分整帧和截断、残尾、多余像素。
        for len in [0, 20, 23, 25, 28] {
            assert!(check_bgra([3, 2], &bytes[..len], bgra).is_err(), "{len}");
        }
    }

    #[test]
    fn readback_reports_first_mismatch_instead_of_first_pixel() {
        let bgra = [249, 113, 19, 255];
        let mut frame = [bgra; 6];
        frame[4].swap(0, 2);
        frame[5][3] = 0;
        let err = check_bgra([3, 2], frame.as_flattened(), bgra).unwrap_err();
        assert!(err.to_string().contains("(1, 1)"), "{err}");
        assert!(err.to_string().contains("[19, 113, 249, 255]"), "{err}");
    }
}
