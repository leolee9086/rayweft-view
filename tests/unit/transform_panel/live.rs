//! 实体属性的即时数值编辑：真实 egui 输入 → 面板请求 → 文档事务与撤销栈。
use super::*;
use crate::transform_panel::ModifierEdit;
use bevy_ecs::{entity::Entity, world::World};
use egui::{Event, Key, Pos2};
use glam::{Mat4, Vec3};
use rayweft_view::{
    clipping::ClipVolume,
    hierarchy::{Marks, Trees},
    scene::Node,
    transforms::{
        LiveGesture, SceneChange, Transforms,
        clips::{Clip, clip},
        modifiers::{Modifiers, Stack},
        operation::Target,
    },
};
use std::sync::Arc;

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    }
}

fn enter() -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }
}

fn root() -> Node {
    Node {
        source_index: 0,
        parent: None,
        local: Mat4::IDENTITY,
        global: Mat4::IDENTITY,
    }
}

/// 不经过渲染桥的核心测试：同步回调总是成功。用函数项而不是闭包，
/// 保证对任意借用生命周期都满足 FnMut 约束。
fn no_sync(_: &mut World, _: &[Entity]) -> anyhow::Result<()> {
    Ok(())
}

fn fail_sync(_: &mut World, _: &[Entity]) -> anyhow::Result<()> {
    anyhow::bail!("模拟渲染同步失败")
}

fn fail_modifier_sync(_: &mut World) -> anyhow::Result<()> {
    anyhow::bail!("模拟同步失败")
}

struct Harness {
    w: World,
    modifiers: Arc<Modifiers>,
    editor: Editor,
    id: Entity,
    ctx: egui::Context,
    time: f64,
}

impl Harness {
    fn new() -> anyhow::Result<Self> {
        let mut w = World::new();
        let id = w.spawn(root()).id();
        Self::with(w, id, Arc::new(Modifiers::default()))
    }

    fn with(mut w: World, id: Entity, modifiers: Arc<Modifiers>) -> anyhow::Result<Self> {
        Trees.select(&mut w, id)?;
        let mut editor = Editor {
            open: true,
            ..Default::default()
        };
        editor.focus_entity(Transforms.transform_row(&w, id));
        editor.sync_modifiers(&modifiers, &w, Some(id));
        editor.prepare_targets(&Trees, &mut w);
        editor.sync_modifiers(&modifiers, &w, Some(id));
        let mut h = Self {
            w,
            modifiers,
            editor,
            id,
            ctx: egui::Context::default(),
            time: 0.,
        };
        h.frame(vec![]);
        Ok(h)
    }

    fn render(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.time += 0.3;
        let ctx = self.ctx.clone();
        crate::ui_frame::run(
            &ctx,
            egui::RawInput {
                events,
                time: Some(self.time),
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(460., 1200.),
                )),
                ..Default::default()
            },
            |ui| {
                self.editor.show(ui, |_| panic!("数值编辑不应读取选集"));
            },
        )
    }

    /// 与属性宿主一致：绘制后立刻执行待提交动作，再回读文档；实时手势靠这次回读确认。
    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let out = self.render(events);
        self.commit();
        out
    }

    fn commit(&mut self) {
        if let Some(action) = self.editor.pending.take() {
            let result = apply_action(
                &mut self.editor,
                &mut self.w,
                &self.modifiers,
                self.id,
                action,
            );
            self.editor.error = result.err().map(|e| e.to_string());
        }
        self.editor
            .sync_modifiers(&self.modifiers, &self.w, Some(self.id));
        if std::mem::take(&mut self.editor.refresh) {
            self.editor.load(Transforms.transform_row(&self.w, self.id));
        }
    }

    fn local(&self) -> Mat4 {
        self.w.get::<Node>(self.id).unwrap().local
    }

    fn position(&self) -> [f32; 3] {
        self.local().w_axis.truncate().to_array()
    }

    fn stack(&self) -> Option<Stack> {
        self.w.get::<Stack>(self.id).cloned()
    }
}

/// 只实现本测试会产生的动作，与 automation::execute_transform 的文档事务等价。
fn apply_action(
    editor: &mut Editor,
    w: &mut World,
    modifiers: &Arc<Modifiers>,
    _id: Entity,
    action: Action,
) -> anyhow::Result<()> {
    match action {
        Action::Operation(op) => {
            let mut poses = false;
            op.run(&Transforms, w, &mut |_, change| {
                poses |= matches!(change, SceneChange::Poses(_));
                Ok((1, false))
            })?;
            if poses {
                editor.refresh = true;
            }
        }
        Action::Modifier(handle, edit) => {
            let target = Transforms.resolve(w, &handle)?;
            match edit {
                ModifierEdit::Set { layer } => modifiers.configure(w, target, layer)?,
                ModifierEdit::Remove { kind } => modifiers.remove(w, target, &kind)?,
                ModifierEdit::Reset => {
                    modifiers.reset(w, target, |_, _| Ok(()))?;
                }
            }
            editor.refresh = true;
        }
        Action::History(redo) => {
            let mut poses = false;
            Transforms.replay_with(w, redo, |_, change| {
                poses |= matches!(change, SceneChange::Poses(_));
                Ok((1, false))
            })?;
            if poses {
                editor.refresh = true;
            }
        }
        _ => anyhow::bail!("测试未预期的动作"),
    }
    Ok(())
}

fn texts(frame: &egui::FullOutput) -> Vec<(String, Pos2)> {
    fn walk(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(String, Pos2)>) {
        match shape {
            egui::Shape::Text(t) => {
                let p = t.visual_bounding_rect().center();
                if clip.contains(p) {
                    out.push((t.galley.text().to_owned(), p));
                }
            }
            egui::Shape::Vec(items) => {
                for s in items {
                    walk(s, clip, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for s in &frame.shapes {
        walk(&s.shape, s.clip_rect, &mut out);
    }
    out
}

fn has_text(frame: &egui::FullOutput, needle: &str) -> bool {
    texts(frame).iter().any(|(text, _)| text.contains(needle))
}

/// 按 y 坐标把数值文本聚成行，并按 x 排序；用于定位表格里的 DragValue。
fn numeric_rows(all: &[(String, Pos2)], after: Pos2, before: Option<Pos2>) -> Vec<Vec<Pos2>> {
    let mut values: Vec<Pos2> = all
        .iter()
        .filter(|(text, p)| {
            p.y > after.y + 4.
                && before.is_none_or(|limit| p.y < limit.y)
                && text.trim().parse::<f32>().is_ok()
        })
        .map(|(_, p)| *p)
        .collect();
    values.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    let mut rows: Vec<Vec<Pos2>> = Vec::new();
    for p in values {
        match rows.last_mut() {
            Some(row) if (row[0].y - p.y).abs() < 8. => row.push(p),
            _ => rows.push(vec![p]),
        }
    }
    rows
}

/// 实体属性位姿表：按轴行（X/Y/Z）与列（0 位置 / 1 旋转 / 2 缩放）定位数值控件。
fn pose_field(frame: &egui::FullOutput, axis: &str, column: usize) -> Pos2 {
    let all = texts(frame);
    let axis_pos = all
        .iter()
        .find(|(text, _)| text == axis)
        .map(|(_, p)| *p)
        .unwrap_or_else(|| panic!("未找到轴标签 {axis}"));
    let mut values: Vec<Pos2> = all
        .iter()
        .filter(|(text, p)| {
            (p.y - axis_pos.y).abs() < 10.
                && p.x > axis_pos.x + 4.
                && text.trim().parse::<f32>().is_ok()
        })
        .map(|(_, p)| *p)
        .collect();
    values.sort_by(|a, b| a.x.total_cmp(&b.x));
    *values
        .get(column)
        .unwrap_or_else(|| panic!("{axis} 行没有第 {column} 列数值：{all:?}"))
}

/// 世界增量表：表头下方四个数值一行的前三行分别是 X/Y/Z，列为平移/枢轴/旋转/缩放。
fn world_field(frame: &egui::FullOutput, row: usize, column: usize) -> Pos2 {
    let all = texts(frame);
    let header = all
        .iter()
        .find(|(text, _)| text == "平移 m")
        .map(|(_, p)| *p)
        .expect("未找到世界增量表头");
    let rows = numeric_rows(&all, header, None);
    let four: Vec<&Vec<Pos2>> = rows.iter().filter(|row| row.len() == 4).collect();
    let row = four
        .get(row)
        .unwrap_or_else(|| panic!("世界增量没有第 {row} 行：{rows:?}"));
    *row.get(column)
        .unwrap_or_else(|| panic!("世界增量没有第 {column} 列"))
}

/// 裁剪边界表：锚点下方到「变换修改器」之前，每行两个数值（下界、上界）。
fn bound_field(frame: &egui::FullOutput, row: usize, side: usize) -> Pos2 {
    let all = texts(frame);
    let anchor = all
        .iter()
        .find(|(text, _)| text.contains("局部边界"))
        .map(|(_, p)| *p)
        .expect("未找到裁剪边界");
    let heading = all
        .iter()
        .find(|(text, _)| text == "变换修改器")
        .map(|(_, p)| *p)
        .expect("未找到变换修改器标题");
    let rows = numeric_rows(&all, anchor, Some(heading));
    let two: Vec<&Vec<Pos2>> = rows.iter().filter(|row| row.len() == 2).collect();
    let row = two
        .get(row)
        .unwrap_or_else(|| panic!("裁剪边界没有第 {row} 行：{rows:?}"));
    *row.get(side)
        .unwrap_or_else(|| panic!("裁剪边界没有第 {side} 列"))
}

fn value_right_of(frame: &egui::FullOutput, label: &str) -> Pos2 {
    let all = texts(frame);
    let label_pos = all
        .iter()
        .find(|(text, _)| text == label)
        .map(|(_, p)| *p)
        .unwrap_or_else(|| panic!("未找到参数标签 {label}"));
    let mut values: Vec<Pos2> = all
        .iter()
        .filter(|(text, p)| {
            (p.y - label_pos.y).abs() < 10.
                && p.x > label_pos.x + 4.
                && text.trim().parse::<f32>().is_ok()
        })
        .map(|(_, p)| *p)
        .collect();
    values.sort_by(|a, b| a.x.total_cmp(&b.x));
    *values.first().expect("参数行没有数值控件")
}

fn click_at(h: &mut Harness, pos: Pos2) {
    h.frame(vec![Event::PointerMoved(pos), button(pos, true)]);
    h.frame(vec![button(pos, false)]);
}

fn lower(w: &World, id: Entity) -> [Option<f32>; 3] {
    clip(w, id).unwrap().shape.bounds().0
}

#[test]
fn pose_drag_is_live_and_coalesces_into_one_undo() -> anyhow::Result<()> {
    let mut h = Harness::new()?;
    let shown = h.render(vec![]);
    assert!(label_position(&shown, |t| t == "应用变换").is_none());
    let pos = pose_field(&shown, "X", 0);
    h.frame(vec![Event::PointerMoved(pos), button(pos, true)]);
    h.frame(vec![Event::PointerMoved(pos + egui::vec2(30., 0.))]);
    let first = h.position()[0];
    assert!(first > 0.2, "拖动首帧就应写入文档：{first}");
    h.frame(vec![Event::PointerMoved(pos + egui::vec2(60., 0.))]);
    let last = h.position()[0];
    assert!(last > first, "继续拖动应累计：{first} -> {last}");
    assert!(h.editor.pending.is_none());
    h.frame(vec![button(pos + egui::vec2(60., 0.), false)]);
    assert_eq!(h.editor.rotation, [0.; 3]);
    assert_eq!(h.editor.scale, [1.; 3]);
    assert_eq!(h.position(), [last, 0., 0.]);
    // 整次拖动合并为一步撤销：一次回到起点，第二次无可撤销。
    Transforms.undo(&mut h.w)?;
    assert_eq!(h.position(), [0.; 3]);
    assert!(Transforms.undo(&mut h.w).is_err());
    Transforms.redo(&mut h.w)?;
    assert_eq!(h.position()[0], last);
    Ok(())
}

#[test]
fn pose_typed_rotation_and_scale_are_cumulative_and_merge_by_gesture() -> anyhow::Result<()> {
    let mut h = Harness::new()?;
    let shown = h.render(vec![]);
    let rot = pose_field(&shown, "X", 1);
    click_at(&mut h, rot);
    h.frame(vec![]);
    h.frame(vec![Event::Text("45".into())]);
    let first = h.local();
    assert!(first.y_axis.z > 0.7, "旋转 X 45° 应即时生效：{first:?}");
    h.frame(vec![enter()]);
    assert_eq!(h.editor.rotation, [0.; 3]);
    // 第二次输入是相对当前姿态的新增量，而非重复应用同一目标。
    let shown = h.render(vec![]);
    let rot = pose_field(&shown, "X", 1);
    click_at(&mut h, rot);
    h.frame(vec![]);
    h.frame(vec![Event::Text("30".into())]);
    let second = h.local();
    assert!(
        second.y_axis.z > 0.9 && second.y_axis.y > 0.1,
        "第二次旋转应叠加到 75°：{second:?}"
    );
    h.frame(vec![enter()]);
    // 两次独立输入各占一步；先撤销回到 45°，再撤销回到起点。
    Transforms.undo(&mut h.w)?;
    assert_eq!(h.local(), first);
    Transforms.undo(&mut h.w)?;
    assert_eq!(h.local(), Mat4::IDENTITY);
    Ok(())
}

#[test]
fn invalid_pose_values_are_rejected_and_blur_does_not_pollute_scene() -> anyhow::Result<()> {
    let mut h = Harness::new()?;
    let shown = h.render(vec![]);
    let scale = pose_field(&shown, "X", 2);
    click_at(&mut h, scale);
    h.frame(vec![]);
    h.frame(vec![Event::Text("-1".into())]);
    assert!(h.editor.pending.is_none(), "负缩放不应生成请求");
    assert!(
        h.editor
            .error
            .as_deref()
            .is_some_and(|e| e.contains("缩放")),
        "应提示缩放错误：{:?}",
        h.editor.error
    );
    assert_eq!(h.local(), Mat4::IDENTITY);
    assert!(Transforms.undo(&mut h.w).is_err(), "无效输入不能写历史");
    // 失焦：丢弃无效草稿，不把负缩放写进场景。
    h.frame(vec![enter()]);
    h.frame(vec![]);
    assert_eq!(h.local(), Mat4::IDENTITY);
    assert_eq!(h.editor.scale, [1.; 3]);
    // 改成有效值即生效，并可撤销。
    let shown = h.render(vec![]);
    let scale = pose_field(&shown, "X", 2);
    click_at(&mut h, scale);
    h.frame(vec![]);
    h.frame(vec![Event::Text("2".into())]);
    assert_eq!(h.local().x_axis.truncate(), Vec3::new(2., 0., 0.));
    h.frame(vec![enter()]);
    Transforms.undo(&mut h.w)?;
    assert_eq!(h.local(), Mat4::IDENTITY);
    Ok(())
}

#[test]
fn invalid_pose_draft_does_not_block_the_next_field() -> anyhow::Result<()> {
    let mut h = Harness::new()?;
    let shown = h.render(vec![]);
    let scale = pose_field(&shown, "X", 2);
    click_at(&mut h, scale);
    h.frame(vec![]);
    h.frame(vec![Event::Text("-1".into())]);
    assert!(h.editor.pending.is_none() && h.editor.error.is_some());
    // 不回车，直接点到位置输入框：残留的无效缩放被丢弃，位置输入照常生效。
    let shown = h.render(vec![]);
    let pos = pose_field(&shown, "X", 0);
    click_at(&mut h, pos);
    h.frame(vec![]);
    h.frame(vec![Event::Text("2".into())]);
    assert_eq!(h.local().w_axis.truncate(), Vec3::new(2., 0., 0.));
    assert_eq!(h.editor.scale, [1.; 3]);
    h.frame(vec![enter()]);
    Transforms.undo(&mut h.w)?;
    assert_eq!(h.local(), Mat4::IDENTITY);
    Ok(())
}

#[test]
fn world_controls_apply_live_with_fixed_and_selection_pivot() -> anyhow::Result<()> {
    let mut h = Harness::new()?;
    let b = h.w.spawn(root()).id();
    h.w.get_mut::<Node>(b).unwrap().local = Mat4::from_translation(Vec3::X * 3.);
    h.w.get_mut::<Node>(b).unwrap().global = Mat4::from_translation(Vec3::X * 3.);
    h.editor.change_marks(&mut h.w, Marks::Extend(vec![b]))?;
    assert_eq!(h.editor.pivot, [0.; 3]);
    h.frame(vec![]);
    let shown = h.frame(vec![]);
    let header = label_center(&shown, "世界多选 · 2 项");
    click_at(&mut h, header);
    for _ in 0..4 {
        h.frame(vec![]);
    }
    let shown = h.render(vec![]);
    assert!(label_position(&shown, |t| t == "应用世界增量").is_none());
    // 拖动平移 X：两盏灯（两个根）同时移动，一次拖动一步撤销。
    let shift = world_field(&shown, 0, 0);
    h.frame(vec![Event::PointerMoved(shift), button(shift, true)]);
    h.frame(vec![Event::PointerMoved(shift + egui::vec2(30., 0.))]);
    let a1 = h.position()[0];
    let b1 = h.w.get::<Node>(b).unwrap().local.w_axis.x;
    assert!(a1 > 0.2 && (b1 - 3. - a1).abs() < 1e-4, "{a1} {b1}");
    h.frame(vec![Event::PointerMoved(shift + egui::vec2(60., 0.))]);
    let a2 = h.position()[0];
    let b2 = h.w.get::<Node>(b).unwrap().local.w_axis.x;
    assert!(a2 > a1 && (b2 - 3. - a2).abs() < 1e-4, "{a2} {b2}");
    h.frame(vec![button(shift + egui::vec2(60., 0.), false)]);
    assert_eq!(h.editor.shift, [0.; 3]);
    Transforms.undo(&mut h.w)?;
    assert_eq!(h.position(), [0.; 3]);
    assert_eq!(h.w.get::<Node>(b).unwrap().local.w_axis.x, 3.);
    assert!(Transforms.undo(&mut h.w).is_err());
    Transforms.redo(&mut h.w)?;
    assert_eq!(h.position()[0], a2);
    // 输入旋转角：绕固定枢轴旋转两个根，各自按 90° 移动。
    let shown = h.render(vec![]);
    let turn = world_field(&shown, 2, 2);
    click_at(&mut h, turn);
    h.frame(vec![]);
    h.frame(vec![Event::Text("90".into())]);
    let a = h.position();
    let bpos = h.w.get::<Node>(b).unwrap().local.w_axis.truncate();
    assert!(a[0].abs() < 1e-3 && (a[1] - a2).abs() < 1e-3, "{a:?}");
    assert!(
        bpos.x.abs() < 1e-3 && (bpos.y - (3. + a2)).abs() < 1e-3,
        "{bpos:?}"
    );
    h.frame(vec![enter()]);
    Transforms.undo(&mut h.w)?;
    assert!((h.position()[0] - a2).abs() < 1e-4);
    Ok(())
}

#[test]
fn modifier_parameters_are_live_merge_drag_and_reject_invalid() -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = cordis::Context::new();
    let transform = rt
        .block_on(ctx.spawn(cordis::PreparedPlugin::from_input(
            rayweft_view::transforms::TransformPlugin,
            (),
        )))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let modifiers = ctx.try_service::<Modifiers>()?;
    let animation = rt
        .block_on(ctx.spawn(cordis::PreparedPlugin::from_input(
            rayweft_view::animation::Oscillation,
            (),
        )))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut w = World::new();
    let id = w.spawn(root()).id();
    let mut h = Harness::with(w, id, modifiers.clone())?;
    let shown = h.render(vec![]);
    assert!(label_position(&shown, |t| t == "应用参数").is_none());
    let mount = label_center(&h.render(vec![]), "挂载往返动画");
    click_at(&mut h, mount);
    assert!(h.stack().is_some());
    h.frame(vec![]);
    let shown = h.render(vec![]);
    let amp = value_right_of(&shown, "X 振幅（米）");
    h.frame(vec![Event::PointerMoved(amp), button(amp, true)]);
    h.frame(vec![Event::PointerMoved(amp + egui::vec2(20., 0.))]);
    let first = h.stack().unwrap().layers()[0].values[0];
    assert!(first > 1.05, "拖动首帧就应更新参数：{first}");
    h.frame(vec![Event::PointerMoved(amp + egui::vec2(40., 0.))]);
    let last = h.stack().unwrap().layers()[0].values[0];
    assert!(last > first, "继续拖动应累计：{first} -> {last}");
    h.frame(vec![button(amp + egui::vec2(40., 0.), false)]);
    // 挂载一步 + 整次拖动一步：第一次撤销回到默认参数且仍挂载，第二次才卸载。
    Transforms.undo(&mut h.w)?;
    assert_eq!(h.stack().unwrap().layers()[0].values[0], 1.);
    Transforms.undo(&mut h.w)?;
    assert!(h.stack().is_none());
    Transforms.redo(&mut h.w)?;
    assert!(h.stack().is_some());
    // 超出插件声明范围或同步失败的实时修改都整单拒绝，且不截断重做分支。
    let spec = modifiers.specs().pop().unwrap();
    let mut invalid = spec.defaults();
    invalid.values[3] = 0.;
    let gesture = LiveGesture::default();
    assert!(
        modifiers
            .configure_live(&mut h.w, id, invalid, &gesture, |_| Ok(()))
            .is_err()
    );
    assert_eq!(h.stack().unwrap().layers()[0].values[3], 4.);
    let mut valid = spec.defaults();
    valid.values[0] = 2.;
    assert!(
        modifiers
            .configure_live(&mut h.w, id, valid.clone(), &gesture, fail_modifier_sync,)
            .is_err()
    );
    assert_eq!(h.stack().unwrap().layers()[0].values[0], 1.);
    Transforms.redo(&mut h.w)?;
    assert!(h.stack().is_some());
    drop((transform, animation));
    Ok(())
}

#[test]
fn clip_bounds_are_live_merge_drag_and_reject_invalid() -> anyhow::Result<()> {
    let mut w = World::new();
    let config = Clip {
        enabled: true,
        shape: ClipVolume::new([Some(-1.); 3], [Some(1.); 3])?,
        filter: Default::default(),
    };
    let (id, ()) = Transforms.create_clip(&mut w, "框", Mat4::IDENTITY, config, |_, _| Ok(()))?;
    let mut h = Harness::with(w, id, Arc::new(Modifiers::default()))?;
    let shown = h.render(vec![]);
    assert!(label_position(&shown, |t| t == "应用边界").is_none());
    assert!(label_position(&shown, |t| t == "还原草稿").is_none());
    let lower_x = bound_field(&shown, 0, 0);
    h.frame(vec![Event::PointerMoved(lower_x), button(lower_x, true)]);
    h.frame(vec![Event::PointerMoved(lower_x + egui::vec2(30., 0.))]);
    let first = lower(&h.w, id)[0].unwrap();
    assert!(first > -1.0, "拖动首帧就应更新裁剪面：{first}");
    h.frame(vec![Event::PointerMoved(lower_x + egui::vec2(60., 0.))]);
    let last = lower(&h.w, id)[0].unwrap();
    assert!(last > first, "继续拖动应累计：{first} -> {last}");
    h.frame(vec![button(lower_x + egui::vec2(60., 0.), false)]);
    // 裁剪记录是结构变更，回放必须走 replay_with 的发布回调。
    Transforms.replay_with(&mut h.w, false, |_, _| Ok(()))?;
    assert_eq!(lower(&h.w, id), [Some(-1.), Some(-1.), Some(-1.)]);
    assert!(clip(&h.w, id).is_some());
    h.frame(vec![]);
    // 输入上界以下但大于对向上界的值：面板拒绝、显示错误、不写文档与历史。
    let shown = h.render(vec![]);
    let lower_x = bound_field(&shown, 0, 0);
    click_at(&mut h, lower_x);
    h.frame(vec![]);
    let rejected = h.frame(vec![Event::Text("2".into())]);
    assert!(h.editor.pending.is_none());
    assert!(
        has_text(&rejected, "对向裁剪面必须有正间距"),
        "未显示边界错误"
    );
    assert_eq!(lower(&h.w, id), [Some(-1.), Some(-1.), Some(-1.)]);
    h.frame(vec![enter()]);
    h.frame(vec![]);
    assert_eq!(lower(&h.w, id), [Some(-1.), Some(-1.), Some(-1.)]);
    // 改成有效值即时生效并可撤销。
    let shown = h.render(vec![]);
    let lower_x = bound_field(&shown, 0, 0);
    click_at(&mut h, lower_x);
    h.frame(vec![]);
    h.frame(vec![Event::Text("0.5".into())]);
    assert_eq!(lower(&h.w, id)[0], Some(0.5));
    h.frame(vec![enter()]);
    Transforms.replay_with(&mut h.w, false, |_, _| Ok(()))?;
    assert_eq!(lower(&h.w, id)[0], Some(-1.));
    // 无效草稿在切换到另一个面时被丢弃，不阻塞新的有效输入。
    h.frame(vec![]);
    let shown = h.render(vec![]);
    let lower_x = bound_field(&shown, 0, 0);
    click_at(&mut h, lower_x);
    h.frame(vec![]);
    h.frame(vec![Event::Text("2".into())]);
    assert!(h.editor.pending.is_none());
    let shown = h.render(vec![]);
    let upper_x = bound_field(&shown, 0, 1);
    click_at(&mut h, upper_x);
    h.frame(vec![]);
    h.frame(vec![Event::Text("0.5".into())]);
    let bounds = clip(&h.w, id).unwrap().shape.bounds();
    assert_eq!(bounds.0[0], Some(-1.));
    assert_eq!(bounds.1[0], Some(0.5));
    h.frame(vec![enter()]);
    Ok(())
}

#[test]
fn stale_entity_and_stale_document_are_rejected_without_history() -> anyhow::Result<()> {
    // 过期选集句柄：世界增量整单拒绝，不移动仍在的根，也不写历史。
    let mut h = Harness::new()?;
    let ghost = h.w.spawn(root()).id();
    h.w.despawn(ghost);
    h.editor.marked = [h.id.to_bits().to_string(), ghost.to_bits().to_string()].into();
    h.editor.world = Some(h.w.id());
    h.editor.reset_world();
    h.editor.shift = [1., 0., 0.];
    h.editor.live_world(true, true, true, true);
    let Some(Action::Operation(op)) = h.editor.pending.take() else {
        panic!("应生成世界增量请求")
    };
    let err = op
        .run(&Transforms, &mut h.w, &mut |_, _| Ok((1, false)))
        .unwrap_err();
    assert!(err.to_string().contains("节点已移除"), "{err:#}");
    assert_eq!(h.position(), [0.; 3]);
    assert!(Transforms.undo(&mut h.w).is_err());
    h.editor.reset_world();
    // 旧文档的实体句柄：即使位型在新世界也合法，也必须整单拒绝。
    let other = World::new();
    h.editor.world = Some(other.id());
    h.editor.position = [1., 0., 0.];
    h.editor.live_pose(true, true, true);
    let Some(Action::Operation(op)) = h.editor.pending.take() else {
        panic!("应生成位姿请求")
    };
    let err = op
        .run(&Transforms, &mut h.w, &mut |_, _| Ok((1, false)))
        .unwrap_err();
    assert!(err.to_string().contains("文档已切换"), "{err:#}");
    assert_eq!(h.position(), [0.; 3]);
    assert!(Transforms.undo(&mut h.w).is_err());
    // 已删除的实体：位姿事务在文档线程拒绝，旧快照不能复活对象。
    h.editor.world = Some(h.w.id());
    h.editor.end_pose();
    h.editor.position = [1., 0., 0.];
    h.editor.live_pose(true, true, true);
    let Some(Action::Operation(op)) = h.editor.pending.take() else {
        panic!("应生成位姿请求")
    };
    h.w.despawn(h.id);
    let err = op
        .run(&Transforms, &mut h.w, &mut |_, _| Ok((1, false)))
        .unwrap_err();
    assert!(err.to_string().contains("节点已移除"), "{err:#}");
    assert!(h.w.get::<Node>(h.id).is_none());
    assert!(Transforms.undo(&mut h.w).is_err());
    Ok(())
}

#[test]
fn core_live_world_edit_merges_by_gesture_and_rejects_stale_handles() -> anyhow::Result<()> {
    let mut w = World::new();
    let a = w.spawn(root()).id();
    let b = w
        .spawn({
            let m = Mat4::from_translation(Vec3::X * 2.);
            Node {
                source_index: 0,
                parent: None,
                local: m,
                global: m,
            }
        })
        .id();
    let gesture = LiveGesture::default();
    let shift = rayweft_view::transforms::WorldEdit {
        translation: Some([1., 0., 0.]),
        ..Default::default()
    };
    Transforms.world_edit_live(
        &mut w,
        &[a, b],
        shift,
        rayweft_view::transforms::PivotMode::Fixed,
        &gesture,
        no_sync,
    )?;
    Transforms.world_edit_live(
        &mut w,
        &[a, b],
        shift,
        rayweft_view::transforms::PivotMode::Fixed,
        &gesture,
        no_sync,
    )?;
    assert_eq!(w.get::<Node>(a).unwrap().local.w_axis.x, 2.);
    assert_eq!(w.get::<Node>(b).unwrap().local.w_axis.x, 4.);
    // 同一手势两次采样合并为一步：一次撤销同时回到起点。
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(a).unwrap().local.w_axis.x, 0.);
    assert_eq!(w.get::<Node>(b).unwrap().local.w_axis.x, 2.);
    assert!(Transforms.undo(&mut w).is_err());
    Transforms.redo(&mut w)?;
    // 新身份不合并；过期句柄整单拒绝。
    let other = LiveGesture::default();
    Transforms.world_edit_live(
        &mut w,
        &[a],
        shift,
        rayweft_view::transforms::PivotMode::Fixed,
        &other,
        no_sync,
    )?;
    w.despawn(b);
    let failed = Transforms.world_edit_live(
        &mut w,
        &[a, b],
        shift,
        rayweft_view::transforms::PivotMode::Fixed,
        &other,
        no_sync,
    );
    assert!(failed.is_err());
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(a).unwrap().local.w_axis.x, 2.);
    assert!(Transforms.undo(&mut w).is_err());
    Ok(())
}

#[test]
fn live_clip_edit_is_visible_to_core_history_and_targets_are_stable() -> anyhow::Result<()> {
    // 直接验证核心裁剪实时入口：同手势合并、回到起点弹栈、过期实体拒绝。
    let mut w = World::new();
    let config = Clip {
        enabled: true,
        shape: ClipVolume::new([Some(-1.); 3], [Some(1.); 3])?,
        filter: Default::default(),
    };
    let (id, ()) =
        Transforms.create_clip(&mut w, "框", Mat4::IDENTITY, config.clone(), |_, _| Ok(()))?;
    let gesture = LiveGesture::default();
    let mut next = config.clone();
    next.shape = ClipVolume::new([Some(-0.5); 3], [Some(1.); 3])?;
    let _ = Transforms.configure_clip_live(&mut w, id, next.clone(), &gesture, |_, _| Ok(()))?;
    assert_eq!(lower(&w, id)[0], Some(-0.5));
    // 回到起点：并入后弹栈，不留下净零记录。
    let _ = Transforms.configure_clip_live(&mut w, id, config.clone(), &gesture, |_, _| Ok(()))?;
    assert_eq!(lower(&w, id)[0], Some(-1.));
    Transforms.replay_with(&mut w, false, |_, _| Ok(()))?;
    assert!(clip(&w, id).is_none(), "净零手势不应留下历史");
    // 过期目标在文档线程拒绝，不触发同步。
    let mut other = config.clone();
    other.shape = ClipVolume::new([Some(0.); 3], [Some(1.); 3])?;
    let failed =
        Transforms.configure_clip_live(&mut w, id, other, &LiveGesture::default(), |_, _| Ok(()));
    assert!(failed.is_err());
    Ok(())
}

#[test]
fn core_pose_live_rejects_invalid_and_rolls_back_failed_sync() -> anyhow::Result<()> {
    let mut w = World::new();
    let id = w.spawn(root()).id();
    let gesture = LiveGesture::default();
    Transforms.edit_local_live(
        &mut w,
        id,
        Mat4::from_translation(Vec3::Y),
        &gesture,
        no_sync,
    )?;
    // 非有限或不可逆矩阵拒绝，且不影响已有历史。
    assert!(
        Transforms
            .edit_local_live(
                &mut w,
                id,
                Mat4::from_scale(Vec3::new(0., 1., 1.)),
                &gesture,
                no_sync
            )
            .is_err()
    );
    let mut bad = Mat4::IDENTITY;
    bad.w_axis.x = f32::NAN;
    assert!(
        Transforms
            .edit_local_live(&mut w, id, bad, &gesture, no_sync)
            .is_err()
    );
    assert_eq!(w.get::<Node>(id).unwrap().local.w_axis.y, 1.);
    // 同步失败：恢复原矩阵、不写历史、不截断已有重做分支。
    let result = Transforms.edit_local_live(
        &mut w,
        id,
        Mat4::from_translation(Vec3::Z),
        &gesture,
        fail_sync,
    );
    assert!(result.is_err());
    assert_eq!(w.get::<Node>(id).unwrap().local.w_axis.y, 1.);
    assert_eq!(w.get::<Node>(id).unwrap().local.w_axis.z, 0.);
    Transforms.undo(&mut w)?;
    assert_eq!(w.get::<Node>(id).unwrap().local, Mat4::IDENTITY);
    assert!(Transforms.undo(&mut w).is_err());
    Ok(())
}

#[test]
fn live_pose_operation_target_is_checked_against_the_current_world() -> anyhow::Result<()> {
    let mut w = World::new();
    let id = w.spawn(root()).id();
    let gesture = LiveGesture::default();
    let action = Action::Operation(rayweft_view::transforms::operation::Operation::new(
        Target::Local(w.id(), id),
        move |api, w, id, publish| {
            api.edit_local_live(
                w,
                id,
                Mat4::from_translation(Vec3::X),
                &gesture,
                |w, ids| publish(w, SceneChange::Poses(ids.to_vec())),
            )
        },
    ));
    let Action::Operation(op) = action else {
        unreachable!()
    };
    op.run(&Transforms, &mut w, &mut |_, _| Ok((1, false)))?;
    assert_eq!(w.get::<Node>(id).unwrap().local.w_axis.x, 1.);
    Ok(())
}
