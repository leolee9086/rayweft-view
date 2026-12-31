//! 桌面、无头、快速导出和工具共用的设备入口。调用方只声明工作内容。
//! 光纬只有一套统一光追渲染管线。场景一直可编辑，不根据猜测或统计的材质、
//! 灯光等特性选择或编译变体；所有性能优化和改进都必须在这个前提下成立。
//! Trace 包含视口、摄影、全景和无窗口出图。Raster 只做预览，不是光追回退。
use anyhow::{Result, ensure};
use rayweft_render_device_api::{Factory, PipelineBatch, Pipelines};
use std::sync::Arc;
use threert_render::gpu::{Gpu, PipelineMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workload {
    Trace,
    Raster,
}

/// 外部传入的设备和直接使用 LiveCore 的诊断工具都不能绕过光纬的设备契约。
pub(crate) fn require_trace(gpu: &Gpu) -> Result<()> {
    ensure!(
        gpu.has_scene_independent_pipelines(),
        "光纬光追必须使用统一管线设备"
    );
    Ok(())
}

/// 最终设备与持久缓存都已就绪时通知宿主。预览可在光追管线准备期间并行绘制。
pub fn open(work: Workload, factory: Option<Factory>, ready: impl FnOnce(&Gpu)) -> Result<Gpu> {
    let mut options = crate::cache::gpu_options();
    options.pipelines = match work {
        Workload::Trace => PipelineMode::SceneIndependent,
        Workload::Raster => PipelineMode::OnDemand,
    };
    let factory = factory.unwrap_or(native);
    // 以窗口切换状态文字的同一个回调为界。设备和缓存打开不计入管线准备。
    let start = std::time::Instant::now();
    let mut prepared = None;
    let result = pollster::block_on(Gpu::new_async_with_factory(options, Some(factory), |gpu| {
        ready(gpu);
        prepared = Some(std::time::Instant::now());
    }))
    .and_then(|gpu| {
        if work == Workload::Trace {
            require_trace(&gpu)?;
        }
        Ok(gpu)
    });
    if let Some(then) = prepared {
        crate::diagnostic!(
            "device_work={work:?} device_ready_ms={:.3} pipeline_prepare_ms={:.3} success={}",
            (then - start).as_secs_f64() * 1000.,
            then.elapsed().as_secs_f64() * 1000.,
            result.is_ok()
        );
    }
    result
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
