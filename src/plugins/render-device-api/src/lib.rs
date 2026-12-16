//! 设备协商只发生在创建渲染器之前，逐帧执行不经过 Cordis。
use anyhow::Result;
use wgpu::{Adapter, Device, DeviceDescriptor, Queue};

pub type Factory = fn(&Adapter, &DeviceDescriptor<'_>) -> Result<(Device, Queue)>;

/// 同一视口的预览与光追必须使用同一对设备和队列。
pub struct DeviceProvider {
    pub open: Factory,
    pub create: fn() -> Box<dyn FramePass>,
    pub label: &'static str,
    pub start_enabled: bool,
}

/// 借用当前场景的缓冲区。禁用时宿主直接使用 ThreeRT 原生输出。
pub struct Sources<'a> {
    pub radiance: wgpu::BindingResource<'a>,
    pub motion: wgpu::BindingResource<'a>,
    pub auto_exposure: wgpu::BindingResource<'a>,
    pub trace_size: [u32; 2],
    /// 输出纹理左上角在完整画幅内的像素坐标，包含分块邻域。
    pub film_origin: [u32; 2],
    pub exposure: f32,
    pub automatic: bool,
}
/// 实例属于渲染线程，面板和命令系统不接触原生句柄。
pub trait FramePass {
    /// 暂停调度时使历史与输出失效。不得释放仍在队列中使用的资源。
    fn suspend(&mut self);
    fn pending(&self) -> bool;
    fn preparation_status(&self) -> Option<&'static str> {
        None
    }
    /// 准备完成时唤醒静止窗口；只有回调，不持有窗口生命周期。
    fn set_waker(&mut self, wake: std::sync::Arc<dyn Fn() + Send + Sync>);
    fn completed(&self) -> bool;
    fn prepare(&mut self, device: &Device, size: [u32; 2]) -> Result<()>;
    fn encode(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut wgpu::CommandEncoder,
        source: Sources<'_>,
        reset: bool,
    ) -> Result<()>;
    fn submit(&mut self, device: &Device, queue: &Queue) -> Result<Option<&wgpu::Buffer>>;
    fn output(&self) -> Option<&wgpu::Buffer>;
}
impl cordis::Service for DeviceProvider {
    const NAME: &'static str = "rayweft/render/device-provider/v1";
}
