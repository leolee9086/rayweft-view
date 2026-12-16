//! Cordis 暴露操作，状态随 Bevy World 销毁。外部系统只需提交局部矩阵，
//! 渲染提取通过返回的实体列表或 Changed<Node> 消费世界变换。
use crate::scene::Node;
use anyhow::{Context as _, Result, ensure};
use bevy_ecs::prelude::{Entity, Resource, World};
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use glam::{Mat4, Vec3};
use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    sync::Arc,
};

/// 保留原始仿射基（包括剪切、镜像），不经过有损 TRS 分解。
/// 父空间绕自身原点按 X、Y、Z 依次旋转；缩放沿节点本地各轴。
#[derive(Clone, Copy, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PoseEdit {
    pub position: Option<[f32; 3]>,
    pub rotate_deg: Option<[f32; 3]>,
    pub scale_by: Option<[f32; 3]>,
}
impl PoseEdit {
    pub fn matrix(self, mut m: Mat4) -> Result<Mat4> {
        let position = self.position.map(Vec3::from).unwrap_or(m.w_axis.truncate());
        if let Some(angles) = self.rotate_deg {
            let [x, y, z] = angles.map(f32::to_radians);
            ensure!(
                x.is_finite() && y.is_finite() && z.is_finite(),
                "旋转角必须有限"
            );
            let r = glam::Quat::from_euler(glam::EulerRot::ZYX, z, y, x);
            m = Mat4::from_quat(r) * m;
        }
        if let Some([x, y, z]) = self.scale_by {
            ensure!(x > 0. && y > 0. && z > 0., "缩放倍率须为正");
            m.x_axis *= x;
            m.y_axis *= y;
            m.z_axis *= z;
        }
        m.w_axis = position.extend(1.);
        ensure!(
            m.is_finite() && m.inverse().is_finite(),
            "位姿必须有限且可逆"
        );
        Ok(m)
    }
}
pub struct TransformPlugin;
pub struct Transforms;
impl Service for Transforms {
    const NAME: &'static str = "rayweft/scene/transforms";
}
impl Plugin for TransformPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _publication = ctx.provide(Arc::new(Transforms))?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Edit {
    id: Entity,
    parent: Option<Entity>,
    before: Mat4,
    after: Mat4,
}
#[derive(Default, Resource)]
struct History {
    drag: Option<Drag>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}
struct Drag {
    edit: Edit,
    order: Vec<(Entity, Option<Entity>)>,
}

impl Drag {
    // 拖动开始时建立父先子后顺序，预览只走受影响的子树。层级编辑须先结束拖动。
    fn new(w: &mut World, edit: Edit) -> Result<Self> {
        let mut children = HashMap::<Entity, Vec<Entity>>::new();
        for (id, node) in w.query::<(Entity, &Node)>().iter(w) {
            if let Some(p) = node.parent {
                children.entry(p).or_default().push(id);
            }
        }
        let mut order = vec![(edit.id, edit.parent)];
        let mut seen = HashSet::from([edit.id]);
        let mut i = 0;
        while i < order.len() {
            let parent = order[i].0;
            for &child in children.get(&parent).into_iter().flatten() {
                ensure!(seen.insert(child), "变换层级存在循环");
                order.push((child, Some(parent)));
            }
            i += 1;
        }
        Ok(Self { edit, order })
    }

    // 先算完整子树再写入，避免失效实体或数值溢出导致部分提交。
    fn apply(&mut self, w: &mut World, local: Mat4) -> Result<Vec<Entity>> {
        ensure!(
            local.is_finite() && local.row(3) == glam::Vec4::W,
            "需要有限的仿射变换"
        );
        let mut globals = HashMap::with_capacity(self.order.len());
        for &(id, parent) in &self.order {
            let node = w.get::<Node>(id).context("节点已删除")?;
            ensure!(node.parent == parent, "层级已变化");
            let m = if id == self.edit.id {
                ensure!(node.local == self.edit.after, "变换被其他系统修改");
                local
            } else {
                node.local
            };
            let global = match parent {
                None => m,
                Some(p) => {
                    globals
                        .get(&p)
                        .copied()
                        .or_else(|| w.get::<Node>(p).map(|n| n.global))
                        .context("父节点已删除")?
                        * m
                }
            };
            ensure!(global.is_finite(), "世界变换溢出");
            globals.insert(id, global);
        }
        let mut changed = Vec::new();
        for &(id, _) in &self.order {
            let mut n = w.get_mut::<Node>(id).unwrap();
            let global = globals[&id];
            if n.global != global || (id == self.edit.id && n.local != local) {
                if id == self.edit.id {
                    n.local = local;
                }
                n.global = global;
                changed.push(id);
            }
        }
        self.edit.after = local;
        Ok(changed)
    }
}

impl Transforms {
    pub fn begin(&self, w: &mut World, id: Entity) -> Result<()> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().drag.is_none(), "当前文档正在编辑");
        let n = w.get::<Node>(id).context("实体缺少位姿")?;
        let edit = Edit {
            id,
            parent: n.parent,
            before: n.local,
            after: n.local,
        };
        let drag = Drag::new(w, edit)?;
        w.resource_mut::<History>().drag = Some(drag);
        Ok(())
    }
    pub fn preview(&self, w: &mut World, m: Mat4) -> Result<Vec<Entity>> {
        ensure!(w.contains_resource::<History>(), "请先开始变换");
        w.resource_scope(|w, mut h: bevy_ecs::prelude::Mut<History>| {
            h.drag.as_mut().context("请先开始变换")?.apply(w, m)
        })
    }
    /// 仅修改局部位移，保留镜像、非均匀缩放以及导入的剪切。
    pub fn translate_to(&self, w: &mut World, p: Vec3) -> Result<Vec<Entity>> {
        let mut m = w
            .get_resource::<History>()
            .and_then(|h| h.drag.as_ref())
            .context("请先开始变换")?
            .edit
            .after;
        m.w_axis = p.extend(1.);
        self.preview(w, m)
    }
    pub fn commit(&self, w: &mut World) -> Result<()> {
        let h = w.get_resource::<History>().context("请先开始变换")?;
        let e = h.drag.as_ref().context("请先开始变换")?.edit;
        let node = w.get::<Node>(e.id).context("节点已删除")?;
        ensure!(
            node.parent == e.parent && node.local == e.after,
            "提交时位姿已被其他系统修改"
        );
        let mut h = w.resource_mut::<History>();
        h.drag = None;
        if e.before != e.after {
            h.undo.push(e);
            h.redo.clear();
        }
        Ok(())
    }
    pub fn cancel(&self, w: &mut World) -> Result<Vec<Entity>> {
        let m = w
            .get_resource::<History>()
            .and_then(|h| h.drag.as_ref())
            .context("请先开始变换")?
            .edit
            .before;
        let ids = self.preview(w, m)?;
        w.resource_mut::<History>().drag = None;
        Ok(ids)
    }
    /// 文档删除节点或外部系统接管变换时，放弃过期的编辑记录；保留当前场景。
    pub fn invalidate_history(&self, w: &mut World) {
        w.remove_resource::<History>();
    }
    fn replay(&self, w: &mut World, redo: bool) -> Result<Vec<Entity>> {
        let h = w.get_resource::<History>().context("暂无历史")?;
        ensure!(h.drag.is_none(), "请先结束拖动");
        let e = *(if redo { h.redo.last() } else { h.undo.last() }).context("暂无可用记录")?;
        let (from, to) = if redo {
            (e.before, e.after)
        } else {
            (e.after, e.before)
        };
        let ids = Drag::new(w, Edit { after: from, ..e })?.apply(w, to)?;
        let mut h = w.resource_mut::<History>();
        if redo {
            h.redo.pop();
            h.undo.push(e);
        } else {
            h.undo.pop();
            h.redo.push(e);
        }
        Ok(ids)
    }
    pub fn undo(&self, w: &mut World) -> Result<Vec<Entity>> {
        self.replay(w, false)
    }
    pub fn redo(&self, w: &mut World) -> Result<Vec<Entity>> {
        self.replay(w, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotate_scale_affine_origin() -> Result<()> {
        let mut m = Mat4::from_scale(Vec3::new(-2., 3., 1.));
        m.y_axis.x = 1.;
        m.w_axis = Vec3::Z.extend(1.);
        let mut edit = PoseEdit {
            position: None,
            rotate_deg: Some([0., 0., 90.]),
            scale_by: Some([2., 3., 1.]),
        };
        let next = edit.matrix(m)?;
        assert!(next.x_axis.truncate().abs_diff_eq(-Vec3::Y * 4., 1e-5));
        assert!(
            next.y_axis
                .truncate()
                .abs_diff_eq(Vec3::new(-9., 3., 0.), 1e-5)
        );
        assert_eq!(next.w_axis, m.w_axis);
        edit.scale_by = Some([1., 0., 1.]);
        assert!(edit.matrix(m).is_err());
        Ok(())
    }
    fn node(parent: Option<Entity>, local: Mat4) -> Node {
        Node {
            parent,
            local,
            global: local,
            source_index: 0,
        }
    }
    #[test]
    fn concurrent_change_keeps_external_pose() -> Result<()> {
        let mut w = World::new();
        let id = w.spawn(node(None, Mat4::IDENTITY)).id();
        Transforms.begin(&mut w, id)?;
        let pose = Mat4::from_translation(Vec3::Y);
        w.get_mut::<Node>(id).unwrap().local = pose;
        assert!(Transforms.commit(&mut w).is_err());
        assert!(Transforms.cancel(&mut w).is_err());
        Transforms.invalidate_history(&mut w);
        assert_eq!(w.get::<Node>(id).unwrap().local, pose);
        Ok(())
    }
    #[test]
    fn plugin_drag_replay() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let ctx = Context::new();
        let _handle = rt
            .block_on(ctx.spawn(cordis::PreparedPlugin::from_input(TransformPlugin, ())))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let api = ctx.try_service::<Transforms>()?;
        let mut w = World::new();
        let root = w.spawn(node(None, Mat4::IDENTITY)).id();
        let child = w
            .spawn(node(Some(root), Mat4::from_translation(Vec3::Y)))
            .id();
        let sibling = w.spawn(node(None, Mat4::IDENTITY)).id();
        api.begin(&mut w, root)?;
        for i in 1..=20 {
            assert_eq!(
                api.translate_to(&mut w, Vec3::X * i as f32)?,
                vec![root, child]
            );
        }
        assert!(api.translate_to(&mut w, Vec3::X * 20.)?.is_empty());
        api.commit(&mut w)?;
        api.undo(&mut w)?;
        assert_eq!(w.get::<Node>(child).unwrap().global.w_axis.y, 1.);
        assert!(api.undo(&mut w).is_err());
        api.redo(&mut w)?;
        assert_eq!(w.get::<Node>(child).unwrap().global.w_axis.x, 20.);
        assert_eq!(w.get::<Node>(sibling).unwrap().global, Mat4::IDENTITY);
        Ok(())
    }
    #[test]
    fn cancel_preserves_basis_and_rejects_nan() -> Result<()> {
        let mut w = World::new();
        let basis = Mat4::from_scale(Vec3::new(-1., 2., 3.));
        let id = w.spawn(node(None, basis)).id();
        Transforms.begin(&mut w, id)?;
        Transforms.translate_to(&mut w, Vec3::Z)?;
        assert!(Transforms.translate_to(&mut w, Vec3::NAN).is_err());
        assert_eq!(
            w.get::<Node>(id).unwrap().local,
            Mat4::from_translation(Vec3::Z) * basis
        );
        Transforms.cancel(&mut w)?;
        assert_eq!(w.get::<Node>(id).unwrap().local, basis);
        Ok(())
    }
}
