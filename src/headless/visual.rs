//! 无窗正式成片的第二遍仍走同一个会话，只改变遍历顺序或工作窗布局。
use super::{RenderRequest, RenderWait, StageClock};
use crate::render_session::{DisplayState, RenderResult, RenderSession};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use threert_render::live::LiveCore;

/// 调用方在第一遍同步完成后进入。所有输出都在同一暂存目录，任一遍失败都不发布。
pub(super) struct Repeat<'a> {
    pub edge: Option<u32>,
    pub dir: &'a Path,
    pub clock: &'a mut StageClock,
    pub stop: &'a AtomicBool,
}

impl Repeat<'_> {
    pub(super) fn run(
        self,
        session: &mut RenderSession,
        core: &mut LiveCore,
        task: &RenderRequest,
        mut pass: Option<&mut Box<dyn rayweft_render_device_api::FramePass>>,
    ) -> Result<(RenderResult, Value)> {
        let Self {
            edge,
            dir,
            clock,
            stop,
        } = self;
        let (first, next) = session.repeat_pages(task, edge)?;
        // 固定预算只发布最后一段。逻辑帧从零开始，不延用第一遍历史，也不再训练缓存。
        loop {
            ensure!(!stop.load(Ordering::Acquire), "已取消");
            if let Some(done) =
                session.advance(core, &next, 0, DisplayState::Ready, pass.as_deref_mut())?
            {
                ensure!(done == first.stamp.step, "两遍成片的帧数不同");
                break;
            }
        }
        let mut wait = RenderWait::default();
        wait.sync(&core.g.device)?;
        let second = session.finish(core, next.id)?.clone();
        clock.mark("repeat_render");
        let mut report = session.compare_pages(&first, stop)?;
        clock.mark("comparison");

        let (kind, linear, display) = if edge.is_some() {
            ("tile_size", "alternate.exr", "alternate.png")
        } else {
            ("order", "opposite.exr", "opposite.png")
        };
        ensure!(!stop.load(Ordering::Acquire), "已取消");
        // 增强结果是显示色。既不导出假 HDR，也不把内部积分底片挂到增强版上。
        let linear = if task.plan.enhanced() {
            None
        } else {
            second.save_linear(&dir.join(linear))?;
            clock.mark("repeat_exr_write");
            Some(linear)
        };
        ensure!(!stop.load(Ordering::Acquire), "已取消");
        second.save_png(&dir.join(display))?;
        clock.mark("repeat_png_write");
        ensure!(!stop.load(Ordering::Acquire), "已取消");
        let elapsed = clock.stages["repeat_render"];
        report["kind"] = json!(kind);
        report["repeat"] = json!({
            "linear":linear, "display":display, "result":second.metadata(),
            "render_wait_ms":elapsed, "render_detail_ms":wait.breakdown(elapsed),
        });
        Ok((first, report))
    }
}
