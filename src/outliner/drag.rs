//! 实体树拖放：按下即冻结文档、层级版本、选区版本和拖动集合；越过点击/拖动阈值后，
//! 每帧只用本帧可见行的矩形和根层落点带判定落点，松手交给 organize::relocate。
//! 拖已选行搬整份 Trees.members，未选行只搬自己；拖动本身不改选。
use crate::transform_panel::Action;
use anyhow::{Result, ensure};
use bevy_ecs::{
    entity::Entity,
    world::{World, WorldId},
};
use rayweft_view::{
    hierarchy::Trees,
    scene::Node,
    transforms::{
        Transforms, is_camera,
        organize::{DropAt, relocate},
    },
};
use std::collections::HashSet;

/// 本帧渲染出来的可见行：实体、行矩形（屏幕坐标）和缩进层级。
pub type Row = (Entity, egui::Rect, usize);

/// 上/下缘的插位区取行高的四分之一，最宽 9 点；其余中央区域为挂入。
const EDGE: f32 = 9.;

/// 指针落在行内的区域：上/下缘同级插位，中央挂入。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Before,
    Inside,
    After,
}

/// 把行内指针位置换算成落点区域；行外没有落点。
pub fn zone(rect: egui::Rect, pointer: egui::Pos2) -> Option<Zone> {
    if !rect.contains(pointer) {
        return None;
    }
    let edge = (rect.height() * 0.25).min(EDGE);
    if pointer.y < rect.top() + edge {
        Some(Zone::Before)
    } else if pointer.y > rect.bottom() - edge {
        Some(Zone::After)
    } else {
        Some(Zone::Inside)
    }
}

/// 一帧的落点判定：非法时 `reason` 说明为什么不能放，合法时为空。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub at: DropAt,
    pub valid: bool,
    pub reason: &'static str,
}

/// 按下时冻结的文档、层级版本、选区版本、拖动集合和有效分支数。
struct Session {
    world: WorldId,
    tree: u64,
    display: u64,
    selection: u64,
    source: Entity,
    ids: Vec<Entity>,
    /// 有效根（父子同选只留父级），按下时冻结；重挂继承预览直接复用，不在拖动帧重算。
    roots: Vec<Entity>,
    set: HashSet<Entity>,
    branches: usize,
    /// 不可逆的有效根只能在原层排序。记录它们共同允许的目标，避免悬停时重扫选区。
    fixed_parent: Option<Option<Entity>>,
    incompatible: bool,
    same_parent: Option<Option<Entity>>,
}

/// 实体树拖放状态，跨帧保存在 Outline 上；Default 即没有进行中的拖动。
#[derive(Default)]
pub struct Drag {
    session: Option<Session>,
    /// 越过点击/拖动判定窗口后才算真的在拖：按下未移动时仍可能只是一次点击。
    dragging: bool,
}

impl Drag {
    /// 是否真的在拖动（按下后越过阈值，且起始版本未过期）。
    pub fn active(&self) -> bool {
        self.dragging && self.session.is_some()
    }

    /// 这一行是否属于本次拖动的集合，用来淡描来源。
    pub fn carries(&self, id: Entity) -> bool {
        self.session.as_ref().is_some_and(|s| s.set.contains(&id))
    }

    /// 这次拖动搬几棵分支：有效根数，父子同选只计父级。
    pub fn count(&self) -> usize {
        self.session.as_ref().map_or(0, |s| s.branches)
    }

    /// 这次拖动搬运的有效根；没有会话时为空。供继承预览按新父级求值。
    pub fn roots(&self) -> &[Entity] {
        match &self.session {
            Some(s) => s.roots.as_slice(),
            None => &[],
        }
    }

    /// 每帧观察行响应：主键按下即冻结起始版本和集合，越过阈值后才算拖动。
    /// 复选、折叠按钮和右键菜单仍是原来的点击路径，不会变成拖动。
    pub fn observe(&mut self, w: &World, id: Entity, response: &egui::Response) -> Result<()> {
        let (pressed, dragging) = response.ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.is_decidedly_dragging(),
            )
        });
        if pressed && response.is_pointer_button_down_on() {
            self.begin(w, id)?;
        }
        if dragging
            && response.dragged_by(egui::PointerButton::Primary)
            && self.session.as_ref().is_some_and(|s| s.source == id)
        {
            self.dragging = true;
        }
        Ok(())
    }

    /// 冻结此刻的文档、层级版本、选区版本和拖动集合。
    /// 按下的行属于文档选集时搬完整 Trees.members，否则只搬自己；是否已选只看文档。
    fn begin(&mut self, w: &World, row: Entity) -> Result<()> {
        ensure!(w.get::<Node>(row).is_some(), "节点已移除");
        let mut ids: Vec<Entity> = if Trees.selection_covers(w, row, false) {
            Trees.members(w).collect()
        } else {
            Vec::new()
        };
        if ids.is_empty() {
            ids.push(row);
        }
        let set: HashSet<Entity> = ids.iter().copied().collect();
        // 复用提交时的完整祖先覆盖规则。选中祖孙但跳过中间一层时也只搬一棵。
        let roots = Transforms.branch_roots(w, &ids)?;
        let mut same_parent = None;
        let mut fixed_parent = None;
        let mut incompatible = false;
        for (i, &id) in roots.iter().enumerate() {
            let node = w.get::<Node>(id).expect("已校验有效根");
            if i == 0 {
                same_parent = Some(node.parent);
            } else if same_parent != Some(node.parent) {
                same_parent = None;
            }
            if !node.global.is_finite() || !node.global.inverse().is_finite() {
                incompatible |= fixed_parent.is_some_and(|p| p != node.parent);
                fixed_parent = Some(node.parent);
            }
        }
        self.session = Some(Session {
            world: w.id(),
            tree: Trees.revision(w),
            display: rayweft_view::display::revision(w),
            selection: Trees.selection_revision(w),
            source: row,
            set,
            ids,
            branches: roots.len(),
            roots,
            fixed_parent,
            incompatible,
            same_parent,
        });
        self.dragging = false;
        Ok(())
    }

    /// 起始文档、层级版本或选区版本一旦变化，冻结的集合和落点都作废。
    pub fn expire(&mut self, w: &World) -> bool {
        let stale = self.session.as_ref().is_some_and(|s| {
            s.world != w.id()
                || s.tree != Trees.revision(w)
                || s.display != rayweft_view::display::revision(w)
                || s.selection != Trees.selection_revision(w)
        });
        if stale {
            self.cancel();
        }
        stale
    }

    pub fn cancel(&mut self) {
        self.session = None;
        self.dragging = false;
    }

    /// 用本帧可见行矩形和根层落点带重算落点；只扫描传入的可见行，不遍历整棵树。
    /// 按下但还没越过阈值时没有落点，避免把普通点击显示成拖动。
    pub fn target(
        &self,
        w: &World,
        pointer: Option<egui::Pos2>,
        rows: &[Row],
        root: egui::Rect,
        searching: bool,
    ) -> Option<Target> {
        if !self.active() {
            return None;
        }
        let session = self.session.as_ref()?;
        let pointer = pointer?;
        if root.contains(pointer) {
            return Some(judge(w, session, DropAt::Root, Zone::Inside, searching));
        }
        for &(id, rect, _) in rows {
            let Some(zone) = zone(rect, pointer) else {
                continue;
            };
            let at = match zone {
                Zone::Before => DropAt::Before(id),
                Zone::Inside => DropAt::Inside(id),
                Zone::After => DropAt::After(id),
            };
            return Some(judge(w, session, at, zone, searching));
        }
        None
    }

    /// 松手：只有真的拖动过、落点合法且冻结版本未过期才生成文档操作；
    /// 无论结果如何都结束本次拖动。
    pub fn release(&mut self, w: &World, target: Option<Target>) -> Option<Action> {
        if self.expire(w) || !self.active() {
            self.cancel();
            return None;
        }
        let Some(target) = target.filter(|t| t.valid) else {
            self.cancel();
            return None;
        };
        let action = relocate(w, &self.session.as_ref()?.ids, target.at);
        self.cancel();
        Some(Action::Operation(action))
    }
}

/// 判定落点。目标在拖动集合里或位于其中某个成员的分支内会成环；
/// 挂入叶节点相机无意义；换父级时新父级的矩阵必须可逆；
/// 搜索过滤把树压平成匹配行，看不到真实同级，禁止插位。
fn judge(w: &World, session: &Session, at: DropAt, zone: Zone, searching: bool) -> Target {
    let invalid = |reason| Target {
        at,
        valid: false,
        reason,
    };
    let parent = match at {
        DropAt::Root => None,
        DropAt::Before(row) | DropAt::Inside(row) | DropAt::After(row) => {
            let Some(node) = w.get::<Node>(row) else {
                return invalid("节点已变化，请重新拖动");
            };
            if session.covers(w, row) {
                return invalid("不能放到自身或同选的分支里");
            }
            if zone == Zone::Inside {
                Some(row)
            } else {
                node.parent
            }
        }
    };
    if session.incompatible || session.fixed_parent.is_some_and(|p| p != parent) {
        return invalid("所选分支的变换无法求逆，只能在原层排序");
    }
    if parent.is_some_and(|p| is_camera(w, p)) {
        return invalid("相机是叶节点，不能挂入");
    }
    if let Some(parent) = parent
        && session.same_parent != Some(Some(parent))
        && !w
            .get::<Node>(parent)
            .is_some_and(|n| n.global.is_finite() && n.global.inverse().is_finite())
    {
        return invalid("新父级的变换无法求逆，不能保留原世界位置");
    }
    if searching && zone != Zone::Inside {
        return invalid("搜索过滤中看不到同级顺序，请放到行中央挂入或移到根层");
    }
    Target {
        at,
        valid: true,
        reason: "",
    }
}

impl Session {
    /// 目标就是拖动成员之一，或目标在某个成员的分支里（沿父链上溯）。
    /// 防环只需槽位上界；逐帧统计存活实体会让一次悬停也扫完整个文档。
    fn covers(&self, w: &World, mut row: Entity) -> bool {
        for _ in 0..=w.entities().len() {
            if self.set.contains(&row) {
                return true;
            }
            let Some(parent) = w.get::<Node>(row).and_then(|n| n.parent) else {
                return false;
            };
            row = parent;
        }
        true
    }
}

/// 在列表裁剪区内画落点反馈：插位画同级缩进的横线，挂入/非法画行框。
/// 根层落点带由调用者在列表下方单独绘制。
pub fn paint(ui: &egui::Ui, target: &Target, rows: &[Row], clip: egui::Rect) {
    let painter = ui.painter().with_clip_rect(clip);
    let color = if target.valid {
        ui.visuals().selection.stroke.color
    } else {
        ui.visuals().error_fg_color
    };
    match target.at {
        DropAt::Before(row) | DropAt::After(row) => {
            let Some(&(_, rect, depth)) = rows.iter().find(|(id, ..)| *id == row) else {
                return;
            };
            // 与行内容同一缩进：层级缩进 + 折叠位/占位 + 行距。
            let indent = (depth as f32 * 17.).min((rect.width() - 210.).max(0.));
            let x0 = rect.left() + indent + 34.;
            let x1 = (rect.right() - 6.).max(x0);
            let y = if matches!(target.at, DropAt::Before(_)) {
                rect.top() - 1.
            } else {
                rect.bottom() + 1.
            };
            painter.line_segment(
                [egui::pos2(x0, y), egui::pos2(x1, y)],
                egui::Stroke::new(2.5, color),
            );
            painter.circle_filled(egui::pos2(x0, y), 3., color);
            painter.circle_filled(egui::pos2(x1, y), 3., color);
        }
        DropAt::Inside(row) => {
            let Some(&(_, rect, _)) = rows.iter().find(|(id, ..)| *id == row) else {
                return;
            };
            painter.rect_stroke(
                rect.shrink(1.),
                6.,
                egui::Stroke::new(2., color),
                egui::StrokeKind::Inside,
            );
        }
        DropAt::Root => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::world::World;
    use rayweft_view::hierarchy::Marks;

    #[test]
    fn row_edges_insert_siblings_and_center_goes_inside() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200., 34.));
        assert_eq!(zone(rect, egui::pos2(20., 2.)), Some(Zone::Before));
        assert_eq!(zone(rect, egui::pos2(20., 17.)), Some(Zone::Inside));
        assert_eq!(zone(rect, egui::pos2(20., 32.)), Some(Zone::After));
        assert_eq!(zone(rect, egui::pos2(20., -2.)), None);
        assert_eq!(zone(rect, egui::pos2(240., 17.)), None);
    }

    #[test]
    fn judge_keeps_the_dragged_branch_out_and_respects_search() -> Result<()> {
        let mut w = World::new();
        let _ = Trees.get(&mut w);
        let g = Transforms.group(&mut w, None, "组合")?;
        let child = Transforms.group(&mut w, Some(g), "子项")?;
        let other = Transforms.group(&mut w, None, "别处")?;
        let mut drag = Drag::default();
        drag.begin(&w, g)?;
        assert_eq!(drag.count(), 1);
        let s = drag.session.as_ref().expect("会话");
        for (at, zone) in [
            (DropAt::Inside(g), Zone::Inside),
            (DropAt::Before(g), Zone::Before),
            (DropAt::After(child), Zone::After),
            (DropAt::Inside(child), Zone::Inside),
        ] {
            let target = judge(&w, s, at, zone, false);
            assert!(!target.valid, "{at:?} 应非法");
            assert!(target.reason.contains("自身"));
        }
        for (at, zone) in [
            (DropAt::Before(other), Zone::Before),
            (DropAt::Inside(other), Zone::Inside),
            (DropAt::After(other), Zone::After),
            (DropAt::Root, Zone::Inside),
        ] {
            assert!(judge(&w, s, at, zone, false).valid, "{at:?}");
        }
        // 搜索过滤把树压平成匹配行：同级插位含糊，中央挂入和根层仍明确。
        let before = judge(&w, s, DropAt::Before(other), Zone::Before, true);
        assert!(!before.valid && before.reason.contains("搜索"));
        let after = judge(&w, s, DropAt::After(other), Zone::After, true);
        assert!(!after.valid && after.reason.contains("搜索"));
        assert!(judge(&w, s, DropAt::Inside(other), Zone::Inside, true).valid);
        assert!(judge(&w, s, DropAt::Root, Zone::Inside, true).valid);
        // 父子同选只计一棵分支，子项也在不可落点里。
        Trees.select(&mut w, g)?;
        Trees.mark(&mut w, Marks::Extend(vec![g, child]))?;
        drag.begin(&w, child)?;
        assert_eq!(drag.count(), 1);
        let s = drag.session.as_ref().expect("会话");
        assert_eq!(s.ids.len(), 2);
        assert!(!judge(&w, s, DropAt::Before(child), Zone::Before, false).valid);
        let leaf = Transforms.group(&mut w, Some(child), "孙项")?;
        Trees.select(&mut w, g)?;
        Trees.mark(&mut w, Marks::Extend(vec![leaf]))?;
        drag.begin(&w, leaf)?;
        assert_eq!(drag.count(), 1, "祖孙隔层同选也只搬一支");
        Ok(())
    }

    #[test]
    fn judge_requires_invertible_parent_but_allows_same_parent_reorder() -> Result<()> {
        let mut w = World::new();
        let _ = Trees.get(&mut w);
        let bad = Transforms.group(&mut w, None, "奇异父级")?;
        let moved = Transforms.group(&mut w, None, "待搬")?;
        let kid = Transforms.group(&mut w, Some(bad), "坏父级的孩子")?;
        let kid2 = Transforms.group(&mut w, Some(bad), "坏父级的另一个孩子")?;
        w.get_mut::<Node>(bad).unwrap().global =
            glam::Mat4::from_scale(glam::Vec3::new(0., 1., 1.));
        let mut drag = Drag::default();
        drag.begin(&w, moved)?;
        let s = drag.session.as_ref().expect("会话");
        let inside = judge(&w, s, DropAt::Inside(bad), Zone::Inside, false);
        assert!(!inside.valid);
        assert!(inside.reason.contains("求逆"));
        assert!(!judge(&w, s, DropAt::Before(kid), Zone::Before, false).valid);
        assert!(!judge(&w, s, DropAt::After(kid), Zone::After, false).valid);
        // 同父排序只换顺序，不换算局部矩阵，不受父级矩阵限制。
        drag.begin(&w, kid)?;
        let s = drag.session.as_ref().expect("会话");
        assert!(judge(&w, s, DropAt::After(kid2), Zone::After, false).valid);
        assert!(judge(&w, s, DropAt::Before(kid2), Zone::Before, false).valid);
        w.get_mut::<Node>(kid).unwrap().global = glam::Mat4::ZERO;
        drag.begin(&w, kid)?;
        let s = drag.session.as_ref().unwrap();
        assert!(judge(&w, s, DropAt::Before(kid2), Zone::Before, false).valid);
        assert!(!judge(&w, s, DropAt::Root, Zone::Inside, false).valid);
        Ok(())
    }

    #[test]
    fn drag_freezes_the_selection_and_expires_with_the_document() -> Result<()> {
        let mut w = World::new();
        let _ = Trees.get(&mut w);
        let a = Transforms.group(&mut w, None, "甲")?;
        let b = Transforms.group(&mut w, None, "乙")?;
        let c = Transforms.group(&mut w, None, "丙")?;
        Trees.select(&mut w, a)?;
        Trees.mark(&mut w, Marks::Extend(vec![a, b]))?;
        let mut drag = Drag::default();
        drag.begin(&w, a)?;
        let ids: HashSet<Entity> = drag
            .session
            .as_ref()
            .expect("会话")
            .ids
            .iter()
            .copied()
            .collect();
        assert_eq!(ids, [a, b].into());
        assert_eq!(drag.count(), 2);
        // 未选行只搬自己，而且不改选。
        drag.begin(&w, c)?;
        assert_eq!(drag.session.as_ref().expect("会话").ids, [c]);
        assert_eq!(Trees.members(&w).collect::<HashSet<_>>(), [a, b].into());
        // 选区版本变化 → 作废。
        Trees.select(&mut w, a)?;
        assert!(drag.expire(&w));
        assert!(!drag.active());
        assert!(drag.session.is_none());
        // 层级版本变化 → 作废。
        drag.begin(&w, a)?;
        let _ = Transforms.group(&mut w, None, "丁")?;
        assert!(drag.expire(&w));
        assert!(drag.session.is_none());
        // 换了文档 → 作废。
        drag.begin(&w, a)?;
        let other = World::new();
        assert!(drag.expire(&other));
        assert!(drag.session.is_none());
        // 没有会话时松手不产生操作。
        assert!(drag.release(&w, None).is_none());
        Ok(())
    }
}
