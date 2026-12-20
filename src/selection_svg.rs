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
use std::{path::Path, sync::Arc};

pub(crate) struct Snapshot {
    outlines: Arc<Outlines>,
    items: Vec<(glam::Mat4, Geometry)>,
    angle: f32,
    // 一个进程同时只展开一份三角形及空间索引。取消对话框、异常或命令断开也会归还。
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl Snapshot {
    pub fn write(self, path: &Path) -> Result<Report> {
        let parts = self.items.iter().flat_map(|(world, g)| {
            g.0.iter().map(move |p| Part {
                world: *world,
                positions: &p.positions,
                indices: &p.indices,
            })
        });
        self.outlines.export_svg(path, parts, self.angle)
    }
}

impl App {
    pub(crate) fn svg_selection(&mut self, document: u64) -> Result<Snapshot> {
        let model = self.active.as_mut().context("请先打开模型")?;
        ensure!(model.id == document, "文档已切换，请重新选择模型");
        let permit = self
            .svg_slots
            .clone()
            .try_acquire_owned()
            .context("正在导出上一份矢量稿，请稍后再试")?;
        let panel = self
            .view
            .as_ref()
            .and_then(|v| v.panel.as_ref())
            .context("等待视口就绪")?;
        let world = &mut model._document.world;
        let roots = panel
            .transform
            .outline_roots(self.trees.selected(world))
            .collect::<Vec<_>>();
        ensure!(!roots.is_empty(), "请先选择模型或包含模型的组合");
        let ids = descendants(self.trees.get(world), &roots);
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
            angle: panel.tools.selection.angle,
            _permit: permit,
        })
    }

    #[cfg(windows)]
    fn svg_message(&mut self, message: String, busy: bool) {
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
        let snapshot = match self.svg_selection(document) {
            Ok(s) => s,
            Err(e) => return self.svg_message(e.to_string(), false),
        };
        let Some(view) = &self.view else { return };
        let Some(path) = rfd::FileDialog::new()
            .set_parent(view.window.as_ref())
            .add_filter("七视图矢量稿", &["svg"])
            .set_file_name("选区七视图.svg")
            .save_file()
        else {
            return;
        };
        let path = path.with_extension("svg");
        self.svg_message("正在计算选区的七视图可见线…".into(), true);
        let proxy = self.proxy.clone();
        let task = self.status.begin("导出选区七视图");
        let job = std::thread::Builder::new()
            .name("outline-svg".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    snapshot.write(&path)
                }));
                let text = match result {
                    Ok(Ok(report)) => {
                        format!("已保存 {} 条可见线段：{}", report.segments, path.display())
                    }
                    Ok(Err(e)) => format!("导出失败：{e:#}"),
                    Err(_) => "矢量稿计算中断，请检查选区".into(),
                };
                drop(task);
                let _ = proxy.send_event(crate::Message::Execute(Box::new(move |app| {
                    app.svg_message(text, false)
                })));
            });
        if let Err(e) = job {
            self.svg_message(format!("无法启动导出：{e}"), false);
        }
    }
}
