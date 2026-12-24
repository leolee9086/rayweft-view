//! 窗口只保留一份正在建造或积分的摄影世界。编辑核心不参与真实裁剪，
//! 出图请求本身也不持有设备。取消后已提交的 GPU 建场可能稍晚才结束，
//! 因此启动下一次建场要等上一条回执，而不是在同一设备上叠加临时世界。
use super::Shot;
use crate::render_session::{RenderSession, Request, pilot_size};
use anyhow::{Context, Result, ensure};
use rayweft_view::{
    native::SliceStats,
    scene::Document,
    trace::{FrozenScene, Trace},
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{Builder, JoinHandle},
    time::Instant,
};
use threert_render::gpu::Gpu;

pub(crate) struct ActiveShot {
    pub job: Shot,
    physical: Option<Physical>,
}

struct Physical {
    source: Arc<FrozenScene>,
    ready: Option<Box<Trace>>,
}

pub(crate) struct Built {
    task: u64,
    result: Result<(Box<Trace>, SliceStats)>,
}

struct Pending {
    task: u64,
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct SceneBuilder(Option<Pending>);

impl ActiveShot {
    pub fn new(
        job: Shot,
        physical: bool,
        editor: Option<&Trace>,
        doc: &mut Document,
        path: &Path,
    ) -> Result<Self> {
        let physical = if physical {
            let source = editor.context("未准备场景")?.freeze_scene(doc, path)?;
            Some(Physical {
                source: Arc::new(source),
                ready: None,
            })
        } else {
            None
        };
        Ok(Self { job, physical })
    }

    pub fn preparing(&self) -> bool {
        self.physical
            .as_ref()
            .is_some_and(|scene| scene.ready.is_none())
    }

    /// 无论成功、失败还是取消，都只在开启过胶片窗口的那个核心结束分页。
    pub fn cancel(
        &mut self,
        builder: &SceneBuilder,
        session: &mut RenderSession,
        editor: Option<&mut Trace>,
    ) {
        if let Some(p) = &builder.0
            && p.task == self.job.request.id
        {
            p.stop.store(true, Ordering::Relaxed);
        }
        let trace = match &mut self.physical {
            Some(scene) => scene.ready.as_deref_mut(),
            None => editor,
        };
        if let Some(trace) = trace {
            session.end_pages(&mut trace.core);
        }
        // 首帧前还在显示预览或上一张的封版；不能因为取消准备而删除它。
        if session
            .latest()
            .is_ok_and(|r| r.stamp.task == self.job.request.id)
        {
            session.invalidate("cancelled");
        }
    }

    /// 将请求与它实际使用的核心一起交给 RenderSession。未建成绝不回落到完整世界。
    pub fn split<'a>(&'a mut self, editor: &'a mut Trace) -> Result<(&'a mut Shot, &'a mut Trace)> {
        let trace = match &mut self.physical {
            Some(scene) => scene.ready.as_deref_mut().context("真实裁剪场景尚未就绪")?,
            None => editor,
        };
        Ok((&mut self.job, trace))
    }

    pub fn advance(&mut self) -> bool {
        if let Some(scene) = &mut self.physical {
            scene.ready = None;
        }
        self.job.advance()
    }
}

impl SceneBuilder {
    pub fn busy(&self) -> bool {
        self.0.is_some()
    }

    /// 没有可提交的帧时返回 false，事件循环可以休眠；回执同时就是唤醒事件。
    pub fn prepare(
        &mut self,
        active: &ActiveShot,
        editor: &Trace,
        notify: impl FnOnce(Built) + Send + 'static,
    ) -> Result<bool> {
        let Some(scene) = &active.physical else {
            return Ok(true);
        };
        if scene.ready.is_some() {
            return Ok(true);
        }
        if self.busy() {
            return Ok(false);
        }
        let request = active.job.request.clone();
        let task = request.id;
        let source = Arc::clone(&scene.source);
        let gpu = editor.core.g.for_scene();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&stop);
        let handle = Builder::new()
            .name("photo-scene".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    build(&source, request, gpu, &cancelled)
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("摄影建场线程异常")));
                notify(Built { task, result });
            })
            .context("无法启动摄影建场线程")?;
        self.0 = Some(Pending { task, stop, handle });
        Ok(false)
    }

    /// 仅当前机位可以接收。取消后再开新批次，旧回执只负责释放设备占用。
    pub fn accept(
        &mut self,
        active: Option<&mut ActiveShot>,
        built: Built,
    ) -> Result<Option<SliceStats>> {
        if self.0.as_ref().is_none_or(|p| p.task != built.task) {
            return Ok(None);
        }
        let pending = self.0.take().expect("对应的建场任务");
        let Some(active) = active
            .filter(|a| a.job.request.id == built.task && !pending.stop.load(Ordering::Relaxed))
        else {
            return Ok(None);
        };
        let scene = active
            .physical
            .as_mut()
            .context("接收任务不是独立摄影场景")?;
        let (trace, stats) = built.result?;
        scene.ready = Some(trace);
        active.job.request.plan.view.physical = Some(stats);
        Ok(Some(stats))
    }
}

impl Drop for SceneBuilder {
    fn drop(&mut self) {
        // 只有关闭窗口才等待建场结束；平时取消立即还给事件循环。
        if let Some(pending) = self.0.take() {
            pending.stop.store(true, Ordering::Relaxed);
            if pending.handle.join().is_err() {
                eprintln!("退出时摄影建场线程异常");
            }
        }
    }
}

fn build(
    source: &FrozenScene,
    request: Request,
    gpu: Gpu,
    stop: &AtomicBool,
) -> Result<(Box<Trace>, SliceStats)> {
    let start = Instant::now();
    let plan = &request.plan;
    let view = &plan.view;
    let size = if request.mode().is_some() {
        pilot_size(plan.size)
    } else {
        plan.size
    };
    ensure!(gpu.view_fits(size[0], size[1]), "设备不支持这个画幅");
    let evaluated = source.evaluate(view.world, true, view.clips.as_ref(), stop)?;
    let sliced = start.elapsed();
    let _batch = gpu.pipeline_batch();
    let (mut trace, stats) = evaluated.open_with_caps(gpu, view.camera, size, stop, &view.caps)?;
    ensure!(!stop.load(Ordering::Relaxed), "已取消");
    plan.configure_scene(&mut trace.core)?;
    let stats = stats.context("未收到真实裁剪统计")?;
    eprintln!(
        "photo_task={} physical_slice_ms={:.3} photo_scene_ms={:.3} slice={stats:?}",
        request.id,
        sliced.as_secs_f64() * 1000.,
        (start.elapsed() - sliced).as_secs_f64() * 1000.
    );
    Ok((Box::new(trace), stats))
}
