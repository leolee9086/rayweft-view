//! 同一进程、同一相机轨迹比较关闭描边和真实选区，计入光追、UI 与交换链节拍。
//! 不插逐帧设备同步；时间从发出上次动作前量到本帧呈现提交后，不包含硬件鼠标延迟。
use crate::{ActiveModel, Viewport};
use anyhow::{Context, Result, ensure};
use bevy_ecs::entity::Entity;
use rayweft_view::{camera::Orbit, gizmos::Gizmos, hierarchy::Trees};
use std::time::Instant;

const WARM: usize = 16;
const N: usize = 96;
const MOTIONS: [&str; 4] = ["orbit", "zoom", "rotate", "scale"];

#[derive(Default)]
pub(crate) struct MotionRun {
    start: Option<Orbit>,
    last: Option<Instant>,
    times: Vec<f64>,
    step: usize,
    case: usize,
    second: bool,
    targets: Option<[Entity; 2]>,
}

impl MotionRun {
    pub fn tick(
        &mut self,
        model: &mut ActiveModel,
        view: &mut Viewport,
        trees: &Trees,
        gizmos: &Gizmos,
    ) -> Result<bool> {
        // 中途最大化或切换显示器会让不同开关比较不同像素数，不能混入同一批样本。
        let size = view.window.inner_size();
        ensure!(
            (size.width, size.height) == (1920, 1080),
            "基准要求固定 1920×1080，实际 {size:?}"
        );
        let world = &mut model._document.world;
        let start = *self.start.get_or_insert(model.camera);
        if self.targets.is_none() {
            let tree = trees.get(world);
            let find = |name: &str| {
                tree.nodes
                    .values()
                    .find(|n| n.name.as_ref() == name)
                    .map(|n| n.id)
                    .with_context(|| format!("测量模型缺少 {name}"))
            };
            self.targets = Some([find("sample")?, find("assembly")?]);
            println!(
                "motion_start resolution={:?} triangles={}",
                view.window.inner_size(),
                model.triangles
            );
        }
        // 相邻两次使用同一轨迹，交替先开和先关，避免系统负荷缓慢变化偏向一侧。
        let overlay = self.second != self.case.is_multiple_of(2);
        let bytes = view.outline_bytes();
        let fps = view.overlay.fps();
        let presented = view.overlay.count();
        let targets = self.targets.unwrap();
        let mut change = |w: &bevy_ecs::world::World, ids: &[Entity]| {
            let (n, rebuilt) = view.sync_nodes(w, ids, model.native.is_some())?;
            ensure!(!rebuilt && n > 0, "实例预览未走增量同步");
            view.invalidate();
            Ok(())
        };
        if let Some(t) = self.last.take() {
            if self.step > WARM {
                self.times.push(t.elapsed().as_secs_f64() * 1000.);
            }
            if self.step == WARM + N {
                self.times.sort_unstable_by(f64::total_cmp);
                let q = |p: usize| self.times[(N * p).div_ceil(100) - 1];
                let motion = self.case / 4;
                let size = ["small", "large"][self.case % 4 / 2];
                let enabled = self.case % 2;
                if overlay {
                    ensure!(fps.is_some() && presented >= N as u64, "叠层未记录实际呈现");
                } else {
                    ensure!(presented == 0 && fps.is_none(), "关闭后仍然采样");
                }
                ensure!((enabled != 0) == (bytes > 0), "描边分配与开关不符：{bytes}");
                println!(
                    "motion={} size={size} outline={enabled} overlay={overlay} bytes={bytes} fps={fps:?} n={N} p50={:.3} p95={:.3} p99={:.3} max={:.3}",
                    MOTIONS[motion],
                    q(50),
                    q(95),
                    q(99),
                    q(100)
                );
                if motion >= 2 {
                    gizmos.sample(world, None, None, Some(false), &mut change)?;
                }
                self.step = 0;
                self.times.clear();
                self.second = !self.second;
                if !self.second {
                    self.case += 1;
                }
                if self.case == 4 * MOTIONS.len() {
                    return Ok(true);
                }
            }
        }
        let motion = self.case / 4;
        if self.step == 0 {
            let root = targets[self.case % 4 / 2];
            trees.select(world, root)?;
            if motion >= 2 {
                gizmos.begin(
                    world,
                    vec![root.to_bits().to_string()],
                    if motion == 2 { "rotate_y" } else { "scale" }.into(),
                    false,
                    None,
                )?;
            }
        }
        self.last = Some(Instant::now());
        self.step += 1;
        let t = self.step as f32;
        model.camera = start;
        match motion {
            0 => model.camera.rotate(t * 0.8, t * 0.15),
            1 => model.camera.zoom(t * 0.045),
            2 => gizmos.sample(world, None, Some([0., t * 0.45, 0.]), None, &mut change)?,
            _ => gizmos.sample(world, None, Some([1. + t * 0.002; 3]), None, &mut change)?,
        }
        if self.step == 1 {
            view.overlay
                .set_enabled(self.second != self.case.is_multiple_of(2));
            let panel = view.panel.as_mut().context("缺少视口界面")?;
            let style = &mut panel.tools.selection;
            *style = Default::default();
            if self.case.is_multiple_of(2) {
                style.contour = 0.;
                style.crease = 0.;
            }
        }
        view.window.request_redraw();
        Ok(false)
    }
}
