//! 桌面、无头、快速导出和工具共用的设备入口。调用方只声明工作内容。
use anyhow::Result;
use rayweft_render_device_api::{Factory, PipelineBatch, Pipelines};
use std::sync::Arc;
use threert_render::gpu::{Gpu, PipelineMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workload {
    Trace,
    Raster,
}

/// 最终设备与持久缓存都已就绪时通知宿主。预览可在光追管线准备期间并行绘制。
pub fn open(work: Workload, factory: Option<Factory>, ready: impl FnOnce(&Gpu)) -> Result<Gpu> {
    let mut options = crate::cache::gpu_options();
    options.pipelines = match work {
        Workload::Trace => PipelineMode::SceneIndependent,
        Workload::Raster => PipelineMode::OnDemand,
    };
    let factory = factory.unwrap_or(native);
    pollster::block_on(Gpu::new_async_with_factory(options, Some(factory), ready))
}

fn native(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    let desc = rayweft_render_device_api::shared_desktop(desc);
    Ok(pollster::block_on(adapter.request_device(&desc))?)
}

// 插件只依赖 wgpu 和设备接口。所有权留在 ThreeRT，后台线程只克隆设备级句柄。
struct Batch {
    cache: Arc<threert_render::pipeline_cache::PipelineCache>,
    _guard: threert_render::pipeline_cache::CacheBatch,
}

impl PipelineBatch for Batch {
    fn cache(&self) -> &wgpu::PipelineCache {
        self.cache.for_pipeline()
    }
}

pub fn pipelines(gpu: &Gpu) -> Pipelines {
    let cache = gpu.pipeline_cache();
    Pipelines::new(gpu.device.clone(), move || {
        let cache = cache.clone()?;
        Some(Box::new(Batch {
            _guard: cache.batch(),
            cache,
        }))
    })
}
