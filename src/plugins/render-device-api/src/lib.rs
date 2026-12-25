//! 设备协商只发生在创建渲染器之前，逐帧执行不经过 Cordis。
pub mod geometry;
use anyhow::Result;
use wgpu::{Adapter, Device, DeviceDescriptor, Queue};

pub type Factory = fn(&Adapter, &DeviceDescriptor<'_>) -> Result<(Device, Queue)>;

/// 每个进程各有设备及独立内存池。减小池的分配粒度，不改变纹理格式或设备特性。
pub fn shared_desktop<'a>(desc: &DeviceDescriptor<'a>) -> DeviceDescriptor<'a> {
    DeviceDescriptor {
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..desc.clone()
    }
}

/// 宿主为一次创建提供缓存，批次析构时由宿主统一写回。
pub trait PipelineBatch {
    fn cache(&self) -> &wgpu::PipelineCache;
}

/// 可克隆到后台线程，实际创建管线时才开启批次。
#[derive(Clone)]
pub struct Pipelines {
    device: Device,
    begin: std::sync::Arc<dyn Fn() -> Option<Box<dyn PipelineBatch>> + Send + Sync>,
}

impl Pipelines {
    pub fn new(
        device: Device,
        begin: impl Fn() -> Option<Box<dyn PipelineBatch>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            device,
            begin: std::sync::Arc::new(begin),
        }
    }
    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn build<T>(&self, create: impl FnOnce(&Device, Option<&wgpu::PipelineCache>) -> T) -> T {
        let batch = (self.begin)();
        create(&self.device, batch.as_ref().map(|b| b.cache()))
    }
}

/// 同一视口的预览与光追必须使用同一对设备和队列。
pub struct DeviceProvider {
    pub open: Factory,
    pub create: fn() -> Box<dyn FramePass>,
    pub label: &'static str,
    pub start_enabled: bool,
}

/// 静帧后期在同一轮原生积分覆盖全幅后执行。各窗独立，无跨窗时序状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileSpec {
    /// 每轴工作上限（含邻域及过渡），工作原点按 alignment 对齐。
    pub limit: [u32; 2],
    pub alignment: u32,
    /// 过渡两侧仍各有 halo 个真实邻居。blend 为相邻两窗共同输出的宽度。
    pub halo: u32,
    pub blend: u32,
    pub guide: TileGuide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileGuide {
    None,
    FirstDistance,
}

/// 所有坐标均相对完整画幅。核心唯一归属，过渡带在其两侧延伸。
#[derive(Clone, Copy, Debug)]
pub struct Tile {
    pub full: [u32; 2],
    pub core_origin: [u32; 2],
    pub core_size: [u32; 2],
}

pub enum Guide<'a> {
    /// 交互帧的投影速度、深度及反应区，按追踪尺寸排列的 vec4<f32>。
    Motion(wgpu::BindingResource<'a>),
    /// 静帧每像素首击射线距离 f32，背景为零；没有重投影。
    FirstDistance(wgpu::BindingResource<'a>),
    None,
}

/// 借用当前场景的缓冲区。禁用时宿主直接使用 ThreeRT 原生输出。
pub struct Sources<'a> {
    pub radiance: wgpu::BindingResource<'a>,
    pub guide: Guide<'a>,
    pub tile: Option<Tile>,
    pub auto_exposure: wgpu::BindingResource<'a>,
    pub trace_size: [u32; 2],
    /// 输出纹理左上角在完整画幅内的像素坐标，包含分块邻域。
    pub film_origin: [u32; 2],
    pub exposure: f32,
    pub automatic: bool,
}
/// 实例属于渲染线程，面板和命令系统不接触原生句柄。
pub trait FramePass {
    /// 声明后由宿主准备恒定工作尺寸，逐窗 encode(reset=true) → submit → suspend。
    /// 默认仅接收完整帧，避免把依赖全幅上下文的处理器当作局部算子。
    fn tile_spec(&self) -> Option<TileSpec> {
        None
    }
    /// 暂停调度时使历史与输出失效。不得释放仍在队列中使用的资源。
    fn suspend(&mut self);
    fn pending(&self) -> bool;
    /// 仅编码输入的自检插件不会交付显示图，不能被当成就绪的成片来源。
    fn input_only(&self) -> bool {
        false
    }
    fn preparation_status(&self) -> Option<&'static str> {
        None
    }
    /// 准备完成时唤醒静止窗口；只有回调，不持有窗口生命周期。
    fn set_waker(&mut self, wake: std::sync::Arc<dyn Fn() + Send + Sync>);
    fn completed(&self) -> bool;
    fn prepare(&mut self, pipelines: &Pipelines, size: [u32; 2]) -> Result<()>;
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
