//! 活动相机是同一棵树上的叶节点。导航、改焦距和取回机位共用文档的变换历史。
use super::{Entry, History, Node, Transforms, modifiers};
use crate::camera::{ClipSet, Exposure, Frame, Orbit, ViewState};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Entity, Resource, World};
use glam::{Affine3A, Mat4, Quat, Vec3};
use std::sync::Arc;

#[derive(Resource)]
struct ViewCamera {
    entity: Entity,
    last: Orbit,
    last_world: Mat4,
}

/// 当前文档实际驱动视口的实体；界面不能用名称或选中状态推断。
pub fn active_camera(w: &World) -> Option<Entity> {
    w.get_resource::<ViewCamera>().map(|c| c.entity)
}

impl ViewCamera {
    fn effective(&self, matrix: Mat4) -> Result<Orbit> {
        if matrix == self.last_world {
            return Ok(self.last);
        }
        let (eye, q) = camera_frame(matrix)?;
        self.last.with_pose(eye, q, self.last.distance())
    }
}

/// 与 pull_camera 一样按当前世界变换导出，但保存不应修改导航、历史或更新游标。
pub(crate) fn camera_snapshot(w: &World) -> Result<Option<Orbit>> {
    let Some(state) = w.get_resource::<ViewCamera>() else {
        return Ok(None);
    };
    let matrix = w.get::<Node>(state.entity).context("相机已删除")?.global;
    state.effective(matrix).map(Some)
}

pub(crate) fn camera_frame(global: Mat4) -> Result<(Vec3, Quat)> {
    let frame = crate::trace::light_frame(global).context("镜头需要右手世界坐标架")?;
    Ok((frame.w_axis.truncate(), Quat::from_mat4(&frame).normalize()))
}

/// 一次点击或 MCP 请求自成一条历史；焦距、近裁和导航各自合并拖动。
#[derive(Clone)]
pub enum CameraEdit {
    /// 修改世界位姿或镜头数值，保持当前框名单。
    Recall(Orbit),
    /// 取回完整书签，姿态和框名单占同一条历史。
    Bookmark(Frame),
    /// 文档事务开始后再求值，不能把上一帧的预览矩阵当成已提交的姿态。
    FromEntity(Entity),
    Remember {
        camera: Orbit,
        aspect: f32,
    },
    Clips(ClipSet),
    /// 只提交被编辑的字段。不能把旧成片的其他参数或动画预览姿态烘焙进创作基。
    Lens {
        vertical_fov: Option<f32>,
        focal_mm: Option<f32>,
        near_clip: Option<f32>,
        continuing: bool,
    },
    /// 只修改曝光；位姿、镜头和框名单保持不变，随活动相机一起撤销。
    Exposure {
        exposure: Exposure,
        continuing: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Gesture {
    Navigation,
    Lens,
    NearClip,
    Exposure,
}

// 仅相机记录持有附加的镜头数据，普通模型的变换记录不扩容。保留完整 Orbit，
// 不能只从矩阵重算：相同的眼点和方向仍可能有不同的轨道中心、视角或导航模式。
#[derive(Clone, Copy)]
struct Snapshot {
    local: Mat4,
    world: Mat4,
    orbit: Orbit,
}

#[derive(Clone)]
pub(super) struct Change {
    id: Entity,
    parent: Option<Entity>,
    before: Snapshot,
    after: Snapshot,
    // 导航和镜头拖动不持有名单；只有切换作用域时才记录两个共享引用。
    clips: Option<(ClipSet, ClipSet)>,
}

impl Change {
    // 相机不能有子节点。沿用编辑基写入，镜头单改不触碰 Node 或修改器。
    fn write(w: &mut World, id: Entity, to: Snapshot) {
        let current = w.get::<Node>(id).unwrap();
        if current.local != to.local {
            modifiers::author(w, id, to.local, to.world);
        } else if current.global != to.world {
            w.get_mut::<Node>(id).unwrap().global = to.world;
        }
        let mut state = w.resource_mut::<ViewCamera>();
        state.last = to.orbit;
        state.last_world = to.world;
    }

    pub(super) fn apply(&self, w: &mut World, forward: bool) -> Result<Vec<Entity>> {
        let (from, to) = if forward {
            (self.before, self.after)
        } else {
            (self.after, self.before)
        };
        ensure!(active_camera(w) == Some(self.id), "活动相机已切换");
        let node = w.get::<Node>(self.id).context("相机已删除")?;
        ensure!(
            node.parent == self.parent && node.local == from.local,
            "相机变换已被其他系统修改"
        );
        let moved = node.global != to.world;
        if let Some((before, after)) = &self.clips {
            let (was, next) = if forward {
                (before, after)
            } else {
                (after, before)
            };
            ensure!(
                ViewState::read(w).current_clips() == was,
                "机位引用已被其他操作修改"
            );
            super::clips::select(w, next.clone())?;
        }
        Self::write(w, self.id, to);
        Ok(if moved { vec![self.id] } else { Vec::new() })
    }
}

impl Transforms {
    pub fn attach_camera(&self, w: &mut World, cam: Orbit) {
        if active_camera(w).is_none() {
            let global = cam.world_matrix();
            let entity = w
                .spawn((
                    Node {
                        source_index: usize::MAX,
                        parent: None,
                        local: global,
                        global,
                    },
                    crate::native::Label("活动相机".into()),
                ))
                .id();
            w.insert_resource(ViewCamera {
                entity,
                last: cam,
                last_world: global,
            });
        }
    }

    pub fn navigation_changed(&self, w: &World, cam: Orbit) -> bool {
        w.get_resource::<ViewCamera>()
            .is_some_and(|c| c.last != cam)
    }

    pub fn navigation(&self, w: &mut World, cam: Orbit) -> Result<bool> {
        if !self.navigation_changed(w, cam) {
            return Ok(false);
        }
        self.commit_camera(w, cam, Some(Gesture::Navigation), false, None)
    }

    pub fn edit_camera(&self, w: &mut World, edit: CameraEdit) -> Result<bool> {
        match edit {
            CameraEdit::Recall(cam) => self.commit_camera(w, cam, None, true, None),
            CameraEdit::Remember { camera, aspect } => {
                crate::camera::ViewEdit::new(w).remember(camera, aspect)?;
                Ok(true)
            }
            CameraEdit::FromEntity(id) => {
                let frame = crate::camera::Bookmark::frame(w, id)?;
                self.edit_camera(w, CameraEdit::Bookmark(frame))
            }
            CameraEdit::Bookmark(frame) => {
                let live = w
                    .get_resource::<ViewCamera>()
                    .context("尚未绑定活动相机")?
                    .last;
                self.commit_camera(w, frame.restore(live)?, None, true, Some(frame.clips))
            }
            CameraEdit::Clips(clips) => {
                let live = w
                    .get_resource::<ViewCamera>()
                    .context("尚未绑定活动相机")?
                    .last;
                self.commit_camera(w, live, None, true, Some(clips))
            }
            CameraEdit::Lens {
                vertical_fov,
                focal_mm,
                near_clip,
                continuing,
            } => {
                let cam = w
                    .get_resource::<ViewCamera>()
                    .context("尚未绑定活动相机")?
                    .last
                    .with_lens(vertical_fov, focal_mm, near_clip)?;
                let gesture = match (vertical_fov.or(focal_mm), near_clip) {
                    (Some(_), None) => Some(Gesture::Lens),
                    (None, Some(_)) => Some(Gesture::NearClip),
                    _ => None, // 同时修改多项的命令必须独立撤销。
                };
                self.commit_camera(w, cam, gesture, !continuing, None)
            }
            CameraEdit::Exposure {
                exposure,
                continuing,
            } => {
                let cam = w
                    .get_resource::<ViewCamera>()
                    .context("尚未绑定活动相机")?
                    .last
                    .with_exposure(exposure)?;
                self.commit_camera(w, cam, Some(Gesture::Exposure), !continuing, None)
            }
        }
    }

    fn commit_camera(
        &self,
        w: &mut World,
        cam: Orbit,
        gesture: Option<Gesture>,
        start: bool,
        next: Option<ClipSet>,
    ) -> Result<bool> {
        w.init_resource::<History>();
        ensure!(w.resource::<History>().idle(), "请先结束拖动");
        let c = w.get_resource::<ViewCamera>().context("尚未绑定活动相机")?;
        let clips = next.and_then(|next| {
            let current = ViewState::read(w).current_clips();
            (&next != current).then(|| (current.clone(), next))
        });
        if c.last == cam && clips.is_none() {
            return Ok(false);
        }
        let id = c.entity;
        let node = w.get::<Node>(id).context("相机已删除")?;
        let parent = node.parent;
        let before = Snapshot {
            local: node.local,
            world: node.global,
            orbit: c.last,
        };
        let mut after = Snapshot {
            orbit: cam,
            ..before
        };
        if c.last.world_matrix() != cam.world_matrix() {
            // 只改变刚性增量，保留相机缩放和从父级继承的剪切。不要为调焦距反求父矩阵。
            if c.last.rotation() != cam.rotation() {
                let delta = cam.rotation() * c.last.rotation().conjugate();
                after.world = Mat4::from_quat(delta.normalize()) * after.world;
            }
            after.world.w_axis = cam.eye().extend(1.);
            after.local = if let Some(p) = parent {
                let basis = w.get::<Node>(p).context("父节点已删除")?.global;
                ensure!(basis.inverse().is_finite(), "父级不可逆");
                Mat4::from(Affine3A::from_mat4(basis).inverse() * Affine3A::from_mat4(after.world))
            } else {
                after.world
            };
            ensure!(
                after.local.is_finite() && after.local.inverse().is_finite(),
                "导航位姿或父级不可逆"
            );
        }
        if let Some((_, next)) = &clips {
            super::clips::select(w, next.clone())?;
        }
        Change::write(w, id, after);
        let mut h = w.resource_mut::<History>();
        if !start
            && gesture.is_some()
            && h.navigation == gesture
            && let Some(Entry::Camera(last)) = h.undo.last_mut()
            && last.id == id
            && last.parent == parent
            && last.after.local == before.local
        {
            Arc::make_mut(last).after = after;
        } else {
            History::push(
                w,
                Entry::Camera(Arc::new(Change {
                    id,
                    parent,
                    before,
                    after,
                    clips,
                })),
            );
            w.resource_mut::<History>().navigation = gesture;
        }
        Ok(true)
    }

    /// 实体或父级发生变化时从世界矩阵取刚性基；机位回放则直接恢复完整 Orbit。
    pub fn pull_camera(&self, w: &mut World, cam: &mut Orbit) -> Result<bool> {
        let Some(id) = active_camera(w) else {
            return Ok(false);
        };
        let global = w.get::<Node>(id).context("相机已删除")?.global;
        let mut state = w.resource_mut::<ViewCamera>();
        if state.last_world != global {
            state.last = state.effective(global)?;
            state.last_world = global;
        }
        let changed = *cam != state.last;
        *cam = state.last;
        Ok(changed)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/transforms/camera.rs"]
mod tests;
