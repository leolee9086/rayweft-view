//! 窗口和自动化共用选区语义。事件线程只复制世界矩阵和共享几何句柄。
use crate::App;
use anyhow::{Context, Result, ensure};
use rayweft_outline::{
    Outlines,
    vector::{Part, Report},
};
use rayweft_view::{
    preview::outline::descendants,
    scene::{Geometry, Node},
};
use std::sync::Arc;

pub(crate) struct Snapshot {
    outlines: Arc<Outlines>,
    items: Vec<(glam::Mat4, Geometry)>,
    angle: f32,
    // 一个进程同时只展开一份三角形及空间索引。取消对话框、异常或命令断开也会归还。
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl Snapshot {
    pub(crate) fn publish(self, target: &rayweft_output::Target) -> Result<Report> {
        let parts = self.items.iter().flat_map(|(world, g)| {
            g.0.iter().map(move |p| Part {
                world: *world,
                positions: &p.positions,
                indices: &p.indices,
            })
        });
        self.outlines.publish_svg(target, parts, self.angle)
    }
}

#[cfg(windows)]
pub(crate) fn svg_menu(
    ctx: &cordis::Context,
    bus: &Arc<cordis_commands::Commands>,
    _: &(),
) -> Result<()> {
    use crate::viewport_context::{Item, State};
    Item {
        group: 20,
        order: 20,
        state: |app, subject| {
            if subject.on_selection() == State::Hidden {
                State::Hidden
            } else if app.svg_slots.available_permits() == 0 {
                State::Disabled("上一份矢量稿尚未导出完毕")
            } else {
                State::Enabled
            }
        },
        run: |app, target| {
            let chosen = target.selection;
            app.save_svg_roots(chosen.stamp.document, Some(&chosen.roots))
        },
    }
    .mount(ctx, bus, "viewport.svg", "导出 SVG（七视图）…")
}

impl App {
    pub(crate) fn svg_selection(&mut self, document: u64) -> Result<Snapshot> {
        self.svg_snapshot(document, None)
    }

    fn svg_snapshot(
        &mut self,
        document: u64,
        explicit: Option<&[bevy_ecs::entity::Entity]>,
    ) -> Result<Snapshot> {
        ensure!(!self.loading, "等待场景就绪");
        let model = self.active.as_mut().context("请先打开模型")?;
        ensure!(model.id == document, "文档已切换，请重新选择模型");
        let permit = self
            .svg_slots
            .clone()
            .try_acquire_owned()
            .context("正在导出上一份矢量稿，请稍后再试")?;
        let angle = self.view.as_ref().map_or_else(
            || rayweft_outline::Style::default().angle,
            |v| v.selection_style.angle,
        );
        let world = &mut model._document.world;
        // 右键使用经代次校验的快照。其它入口直接读文档，不拿 UI 的勾选行冒充选集。
        let current;
        let roots = if let Some(roots) = explicit {
            roots
        } else {
            current = self.trees.export_roots(world)?;
            &current
        };
        ensure!(!roots.is_empty(), "请先选择模型或包含模型的组合");
        let ids = descendants(self.trees.get(world), roots);
        ensure!(!ids.is_empty(), "选区没有可导出的网格");
        let items = ids
            .into_iter()
            .map(|id| {
                let node = world.get::<Node>(id).context("选中节点已移除")?;
                let geometry = world.get::<Geometry>(id).context("选中几何已移除")?;
                Ok((node.global, geometry.clone()))
            })
            .collect::<Result<_>>()?;
        Ok(Snapshot {
            outlines: self.outlines.clone(),
            items,
            angle,
            _permit: permit,
        })
    }

    #[cfg(windows)]
    pub(crate) fn svg_message(&mut self, message: String, busy: bool) {
        if let Some(view) = &mut self.view {
            if let Some(panel) = &mut view.panel {
                panel.tools.svg_message = Some(message);
                panel.tools.svg_busy = busy;
            }
            view.window.request_redraw();
        }
        self.windows.refresh("tools");
    }

    #[cfg(windows)]
    pub(crate) fn save_svg_dialog(&mut self, document: u64) {
        if let Err(e) = self.save_svg_roots(document, None) {
            self.svg_message(format!("无法导出：{e:#}"), false);
        }
    }

    #[cfg(windows)]
    fn save_svg_roots(
        &mut self,
        document: u64,
        roots: Option<&[bevy_ecs::entity::Entity]>,
    ) -> Result<()> {
        let output = self.reserve_output()?;
        let snapshot = self.svg_snapshot(document, roots)?;
        let request = crate::save_dialog::Request::file("七视图矢量稿", "svg", "选区七视图.svg");
        output.choose_file(self, request, move |app, choice| {
            let job = choice.and_then(|target| {
                let Some(target) = target else { return Ok(()) };
                let task = app.status.begin("导出选区七视图");
                app.file_work(
                    crate::files::Lane::Write,
                    move || {
                        let report = snapshot.publish(&target)?;
                        Ok(format!(
                            "已保存 {} 条可见线段：{}",
                            report.segments,
                            target.path().display()
                        ))
                    },
                    move |app, result| {
                        drop(task);
                        app.svg_message(
                            result.unwrap_or_else(|e| format!("导出失败：{e:#}")),
                            false,
                        );
                    },
                )?;
                app.svg_message("正在计算选区的七视图可见线…".into(), true);
                Ok(())
            });
            if let Err(e) = job {
                app.svg_message(format!("无法导出：{e:#}"), false);
            }
        })
    }
}
