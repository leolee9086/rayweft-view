//! 可选原生运行库。设备和 DLL 在会话销毁后才释放，所有调用限于同一渲染线程。
use anyhow::{Context, Result, ensure};
use ash::vk;
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::Path,
    ptr::NonNull,
};
use wgpu::hal::api::Vulkan;

type Raw = *mut c_void;
type Open = unsafe extern "C" fn(
    vk::Instance,
    vk::PhysicalDevice,
    vk::Device,
    u32,
    *const c_char,
    *mut Raw,
    *mut c_char,
    usize,
) -> i32;
type Probe = unsafe extern "C" fn(Raw, *mut c_char, usize) -> i32;
type Prepare = unsafe extern "C" fn(
    Raw,
    *const c_char,
    u32,
    u32,
    extern "C" fn(*const c_void) -> i32,
    *const c_void,
    *mut c_char,
    usize,
) -> i32;
use std::sync::atomic::{AtomicBool, Ordering};
extern "C" fn cancelled(data: *const c_void) -> i32 {
    // 同步调用期间 C++ 的分片工作线程全部在 prepare 返回前回收。
    unsafe { &*data.cast::<AtomicBool>() }
        .load(Ordering::Acquire)
        .into()
}
type Record = unsafe extern "C" fn(
    Raw,
    vk::CommandBuffer,
    vk::Image,
    vk::Image,
    vk::Image,
    *const f32,
    f32,
    u32,
    u32,
    *mut c_char,
    usize,
) -> i32;
type Finish = unsafe extern "C" fn(Raw, u32);
type Close = unsafe extern "C" fn(Raw);

/// 三张同尺寸纹理。运动通道为对象 ID、深度位、前帧减当前帧的 NDC 位模式。
pub struct Frame {
    pub hdr: vk::Image,
    pub motion: vk::Image,
    pub output: vk::Image,
    pub sky: [f32; 16],
    pub intensity: f32,
    pub reset: bool,
    pub film_origin: [u32; 2],
}
pub struct Session {
    raw: NonNull<c_void>,
    upload: vk::Semaphore,
    published: bool,
    probe: Probe,
    finish: Finish,
    prepare: Prepare,
    record: Record,
    close: Close,
    _device: wgpu::Device,
    _library: Library,
}
// Session 只按值在线程间交接。volk 只允许一个所有者，永不同时录制和准备。
unsafe impl Send for Session {}
fn checked(call: impl FnOnce(*mut c_char, usize) -> i32) -> Result<()> {
    let mut msg = [0i8; 1024];
    let status = call(msg.as_mut_ptr(), msg.len());
    msg[1023] = 0;
    ensure!(
        status == 0,
        "OpenDLSS-NR: {}",
        unsafe { CStr::from_ptr(msg.as_ptr()) }.to_string_lossy()
    );
    Ok(())
}
fn path(p: &Path) -> Result<CString> {
    Ok(CString::new(p.to_str().context("路径无法转换为 UTF-8")?)?)
}
impl Session {
    /// # Safety
    /// 目录必须包含可信的 v3 桥和着色器。仅用于插件创建的设备，初始化与析构时
    /// 独占队列，销毁或改变尺寸前确保引用旧资源的提交已完成。
    pub unsafe fn open(device: &wgpu::Device, dir: &Path) -> Result<Self> {
        ensure!(dir.is_absolute(), "请使用绝对路径加载推理桥");
        let shaders = path(&dir.join("shaders"))?;
        let hal = unsafe { device.as_hal::<Vulkan>() }.context("需要 Vulkan")?;
        ensure!(
            crate::missing_extensions(hal.enabled_device_extensions().iter().copied()).is_empty(),
            "设备未启用 NR 扩展"
        );
        unsafe {
            let lib = Library::new(dir.join("rayweft_nr.dll"))?;
            let open = *lib.get::<Open>(b"rw_nr_open_v3")?;
            let probe = *lib.get::<Probe>(b"rw_nr_probe_v2")?;
            let finish = *lib.get::<Finish>(b"rw_nr_finish_v2")?;
            let prepare = *lib.get::<Prepare>(b"rw_nr_prepare_v3")?;
            let record = *lib.get::<Record>(b"rw_nr_frame_v3")?;
            let close = *lib.get::<Close>(b"rw_nr_close_v2")?;
            let mut raw = std::ptr::null_mut();
            checked(|e, n| {
                open(
                    hal.shared_instance().raw_instance().handle(),
                    hal.raw_physical_device(),
                    hal.raw_device().handle(),
                    hal.queue_family_index(),
                    shaders.as_ptr(),
                    &mut raw,
                    e,
                    n,
                )
            })?;
            Ok(Self {
                upload: vk::Semaphore::null(),
                published: false,
                raw: NonNull::new(raw).context("空 NR 会话")?,
                probe,
                finish,
                prepare,
                record,
                close,
                _device: device.clone(),
                _library: lib,
            })
        }
    }
    /// # Safety
    /// 在队列空闲、尚未绑定模型时检查完整着色器集。
    pub unsafe fn probe(&mut self) -> Result<()> {
        checked(|e, n| unsafe { (self.probe)(self.raw.as_ptr(), e, n) })
    }
    /// # Safety
    /// 独占队列，在所有旧帧完成后调用。尺寸或权重初始化失败须丢弃会话。
    pub unsafe fn prepare(&mut self, model: &Path, w: u32, h: u32) -> Result<()> {
        unsafe { self.prepare_with_cancel(model, w, h, &AtomicBool::new(false)) }
    }
    pub(crate) unsafe fn prepare_with_cancel(
        &mut self,
        model: &Path,
        w: u32,
        h: u32,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let dir = path(model)?;
        checked(|e, n| unsafe {
            (self.prepare)(
                self.raw.as_ptr(),
                dir.as_ptr(),
                w,
                h,
                cancelled,
                std::ptr::from_ref(cancel).cast(),
                e,
                n,
            )
        })
    }
    /// # Safety
    /// 图像均为 SHADER_READ_ONLY_OPTIMAL、单采样单层。输入 RGBA16F、RGBA32Uint，输出
    /// RGBA8Unorm 可作复制目的地。两帧前的提交必须已完成；更换输入前排空旧提交。
    /// cmd 必须处于 render pass 外；提交结果交给 finish。失败须丢弃本次录制与会话。
    pub unsafe fn record(&mut self, cmd: vk::CommandBuffer, frame: &Frame) -> Result<()> {
        let origin = u32::from(u16::try_from(frame.film_origin[0])?)
            | (u32::from(u16::try_from(frame.film_origin[1])?) << 16);
        checked(|e, n| unsafe {
            (self.record)(
                self.raw.as_ptr(),
                cmd,
                frame.hdr,
                frame.motion,
                frame.output,
                frame.sky.as_ptr(),
                frame.intensity,
                frame.reset.into(),
                origin,
                e,
                n,
            )
        })
    }
    /// # Safety
    /// 仅限 probe 成功后、prepare 前的互操作测试，命令和 RGBA8 图像必须来自同一设备。
    pub unsafe fn test_transfer(
        &self,
        cmd: vk::CommandBuffer,
        image: vk::Image,
        rgba: u32,
    ) -> Result<()> {
        type Transfer = unsafe extern "C" fn(Raw, vk::CommandBuffer, vk::Image, u32) -> i32;
        let transfer = unsafe { self._library.get::<Transfer>(b"rw_nr_test_transfer_v2")? };
        ensure!(
            unsafe { transfer(self.raw.as_ptr(), cmd, image, rgba) } == 0,
            "原生测试录制失败"
        );
        Ok(())
    }
    /// 在插件独占的 1 号队列尾部发布全部上传写入。只在首次创建时调用。
    pub(crate) fn signal_upload(&mut self) -> Result<()> {
        unsafe {
            let hal = self._device.as_hal::<Vulkan>().context("需要 Vulkan")?;
            let d = hal.raw_device();
            let q = d.get_device_queue(hal.queue_family_index(), 1);
            if self.upload != vk::Semaphore::null() {
                d.destroy_semaphore(self.upload, None);
                self.upload = vk::Semaphore::null();
            }
            self.published = false;
            self.upload = d.create_semaphore(&Default::default(), None)?;
            let signals = [self.upload];
            d.queue_submit(
                q,
                &[vk::SubmitInfo::default().signal_semaphores(&signals)],
                vk::Fence::null(),
            )?;
            d.queue_wait_idle(q)?;
        }
        Ok(())
    }
    pub(crate) fn publish(&mut self, q: &wgpu::Queue) -> Result<()> {
        if !self.published && self.upload != vk::Semaphore::null() {
            unsafe { q.as_hal::<Vulkan>() }
                .context("需要 Vulkan 队列")?
                .add_wait_semaphore(self.upload, None, vk::PipelineStageFlags::ALL_COMMANDS);
            self.published = true;
        }
        Ok(())
    }
    pub fn finish(&mut self, submitted: bool) {
        unsafe { (self.finish)(self.raw.as_ptr(), submitted.into()) }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            (self.close)(self.raw.as_ptr());
            if self.upload != vk::Semaphore::null()
                && let Some(d) = self._device.as_hal::<Vulkan>()
            {
                d.raw_device().destroy_semaphore(self.upload, None);
            }
        }
    }
}
