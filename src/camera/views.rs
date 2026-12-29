//! 随场景保存的世界机位。Orbit 还含导航半径，不能把它当成跨模型的数据格式。
use super::{ClipSet, Exposure, Orbit};
use crate::{
    native::Label,
    scene::{Document, Node},
    transforms::{Transforms, camera_frame},
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Component, Entity, Resource, World};
use glam::{Mat4, Quat};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Frame {
    pub eye: [f32; 3],
    pub orientation: [f32; 4],
    pub orbit_distance: f32,
    pub vertical_fov: f32,
    /// 曝光随取景一起捕获与恢复；旧文件没有该字段时为手动 EV0。
    pub exposure: Exposure,
    #[serde(rename = "near_clip", serialize_with = "serialize_near")]
    clip: crate::clipping::ClipVolume,
    pub aspect_ratio: f32,
    // 文档内的实体号只在运行时生效，交换层负责映射到稳定路径。
    #[serde(skip)]
    pub(crate) clips: ClipSet,
    // 仅交换时使用：本次归档中对应的变换节点，不是跨文档的实体号。
    #[serde(skip)]
    pub(crate) node: Option<usize>,
    // 机位/活动视图绑定的显示状态；旧档尚未迁移时为 None。
    #[serde(skip)]
    pub(crate) display: Option<u64>,
}

fn serialize_near<S: serde::Serializer>(
    clip: &crate::clipping::ClipVolume,
    s: S,
) -> Result<S::Ok, S::Error> {
    s.serialize_f32(
        clip.projection_near()
            .ok_or_else(|| serde::ser::Error::custom("该裁剪框无法表示为相机近面"))?,
    )
}

impl Frame {
    pub fn clips(&self) -> &ClipSet {
        &self.clips
    }

    pub fn near_clip(&self) -> f32 {
        self.clip.projection_near().expect("机位预设只接受投影近面")
    }

    /// 机位绑定的显示状态编号，供按 (裁剪名单, 状态) 分组求值。未迁移的旧档为 0。
    pub fn display_id(&self) -> u64 {
        self.display.unwrap_or(0)
    }

    pub fn capture(camera: Orbit, aspect: f32) -> Result<Self> {
        ensure!(aspect.is_finite() && aspect > 0., "无效机位画幅");
        let frame = Self {
            eye: camera.eye().to_array(),
            orientation: camera.rotation().to_array(),
            orbit_distance: camera.distance(),
            vertical_fov: camera.vertical_fov(),
            exposure: camera.exposure(),
            clip: camera.clip(),
            aspect_ratio: aspect,
            clips: ClipSet::default(),
            node: None,
            display: None,
        };
        // 也拦截导航计算溢出；不把不可重开的机位写进文件。
        frame.restore(camera)?;
        Ok(frame)
    }

    /// 只继承当前模型的导航尺度。不得从 yaw/pitch 重建带滚转的镜头。
    pub fn restore(&self, base: Orbit) -> Result<Orbit> {
        base.with_exposure(self.exposure)?
            .with_vertical_fov(self.vertical_fov)?
            .with_clip(self.clip)
            .with_pose(
                self.eye.into(),
                Quat::from_array(self.orientation),
                self.orbit_distance,
            )
    }

    pub(crate) fn matrix(&self) -> Mat4 {
        Mat4::from_rotation_translation(Quat::from_array(self.orientation), self.eye.into())
    }

    /// 同一取景在导航时可能来自 yaw/pitch，重开后则是四元数，不比较 Orbit 的内部表示。
    pub fn matches(&self, camera: Orbit) -> bool {
        self.matrix().abs_diff_eq(camera.world_matrix(), 1e-5)
            && (self.orbit_distance - camera.distance()).abs() <= 1e-5
            && (self.vertical_fov - camera.vertical_fov()).abs() <= 1e-4
            && self.exposure == camera.exposure()
            && self.clip == camera.clip()
    }
}

/// 只保留开场快照和活动相机当前使用的裁剪范围。已记机位没有文档级副本。
#[derive(Default, Resource)]
pub struct ViewState {
    active: Option<Frame>,
    // 当前活动状态的裁剪选择镜像；显示状态表是唯一来源。
    pub(crate) current: ClipSet,
    // 最近一次取回、仍在编辑的已保存机位；复制状态时只让它跟随副本。
    pub(crate) recalled: Option<Entity>,
}

impl ViewState {
    pub fn read(w: &World) -> &Self {
        static EMPTY: ViewState = ViewState {
            active: None,
            current: ClipSet::SCENE,
            recalled: None,
        };
        w.get_resource::<Self>().unwrap_or(&EMPTY)
    }
    pub fn current_clips(&self) -> &ClipSet {
        &self.current
    }
}

/// 位姿只属于 Node，名称只属于 Label。顺序与实体号、树的排序和可编辑的名称无关。
#[derive(Component, Clone)]
pub struct Bookmark {
    order: u64,
    orbit_distance: f32,
    vertical_fov: f32,
    exposure: Exposure,
    clip: crate::clipping::ClipVolume,
    aspect_ratio: f32,
    // 绑定状态的裁剪选择镜像，由 display 同步。
    pub(crate) clips: ClipSet,
    // 绑定的显示状态编号；追加导入时先清空，由 display 合并重新绑定。
    pub(crate) state: Option<u64>,
}

impl Bookmark {
    fn new(frame: &Frame, order: u64) -> Self {
        Self {
            order,
            orbit_distance: frame.orbit_distance,
            vertical_fov: frame.vertical_fov,
            exposure: frame.exposure,
            clip: frame.clip,
            aspect_ratio: frame.aspect_ratio,
            clips: frame.clips.clone(),
            state: frame.display,
        }
    }

    fn bundle(frame: &Frame, order: u64) -> (Node, Label, Self) {
        let global = frame.matrix();
        (
            Node {
                source_index: usize::MAX,
                parent: None,
                local: global,
                global,
            },
            Label(format!("机位 {order}").into()),
            Self::new(frame, order),
        )
    }

    pub(crate) fn last_order(w: &mut World) -> u64 {
        // 删除和撤销会把实体暂存到历史中，不能给随后创建的相机分配相同的排序键。
        w.query_filtered::<&Self, bevy_ecs::query::Allow<bevy_ecs::entity_disabling::Disabled>>()
            .iter(w)
            .map(|b| b.order)
            .max()
            .unwrap_or_default()
    }

    pub(crate) fn append(
        mut self,
        w: &mut World,
        order: u64,
        id: Entity,
        ids: &std::collections::HashMap<Entity, Entity>,
    ) {
        self.order = order;
        self.clips = self.clips.remap(w.id(), ids);
        self.state = None;
        w.entity_mut(ids[&id]).insert(self);
    }

    /// 直接按树上被点击的实体取景。历史里暂存的机位没有 Node，不可回放。
    pub fn frame(w: &World, id: Entity) -> Result<Frame> {
        let node = w.get::<Node>(id).context("机位已删除")?;
        let lens = w.get::<Self>(id).context("该节点不是已记机位")?;
        let (eye, rotation) = camera_frame(node.global)?;
        Ok(Frame {
            eye: eye.to_array(),
            orientation: rotation.to_array(),
            orbit_distance: lens.orbit_distance,
            vertical_fov: lens.vertical_fov,
            exposure: lens.exposure,
            clip: lens.clip,
            aspect_ratio: lens.aspect_ratio,
            clips: lens.clips.clone(),
            node: None,
            display: lens.state,
        })
    }

    pub fn clips(&self) -> &ClipSet {
        &self.clips
    }
}

/// 一次只读查询的结果，不能脱离对应的世界或跨结构编辑持有。
pub struct Shot<'w> {
    pub id: Entity,
    pub name: &'w str,
    pub lens: &'w Bookmark,
    world: &'w World,
}
impl Shot<'_> {
    pub fn frame(&self) -> Result<Frame> {
        Bookmark::frame(self.world, self.id)
    }
}

#[derive(Clone, Copy)]
pub struct Views<'w>(&'w World);
impl<'w> Views<'w> {
    pub fn read(w: &'w World) -> Self {
        Self(w)
    }
    pub fn current_clips(self) -> &'w ClipSet {
        ViewState::read(self.0).current_clips()
    }
    pub fn active(self) -> Option<Frame> {
        ViewState::read(self.0).active.clone()
    }
    pub fn shots(self) -> Vec<Shot<'w>> {
        let w = self.0;
        let Some(mut q) = w.try_query::<(Entity, &Node, &Bookmark, Option<&Label>)>() else {
            return vec![];
        };
        let mut shots: Vec<_> = q
            .iter(w)
            .map(|(id, _, lens, label)| Shot {
                id,
                lens,
                name: label.map_or("机位", |v| v.0.as_ref()),
                world: w,
            })
            .collect();
        shots.sort_unstable_by_key(|s| s.lens.order);
        shots
    }
    pub fn numbered(self, number: usize) -> Result<Shot<'w>> {
        self.shots()
            .into_iter()
            .nth(number.checked_sub(1).context("机位编号不存在")?)
            .context("机位编号不存在")
    }
    pub fn shot(self, number: usize) -> Result<Frame> {
        self.numbered(number)?.frame()
    }
    pub fn initial(self, fit: Orbit, shot: Option<usize>) -> Result<Orbit> {
        let frame = match shot {
            Some(n) => Some(self.shot(n)?),
            None => self.active(),
        };
        frame.map_or(Ok(fit), |v| v.restore(fit))
    }
}

pub struct ViewEdit<'w>(&'w mut World);
impl<'w> ViewEdit<'w> {
    pub fn new(w: &'w mut World) -> Self {
        Self(w)
    }
    pub fn remember(&mut self, camera: Orbit, aspect: f32) -> Result<()> {
        let mut frame = Frame::capture(camera, aspect)?;
        // 机位绑定需要状态表：无状态文档先物化承载活动视图裁剪选择的默认状态。
        crate::display::materialize(self.0);
        // 新机位默认引用当前活动视图的显示状态；改框名单时活动视图才会分离副本。
        frame.clips = ViewState::read(self.0).current.clone();
        frame.display = Some(crate::display::current(self.0));
        let order = Bookmark::last_order(self.0) + 1;
        Transforms.create_root(self.0, Bookmark::bundle(&frame, order), |_, _| Ok(()))?;
        Ok(())
    }
    pub fn remove(&mut self, number: usize) -> Result<()> {
        let id = Views::read(self.0).numbered(number)?.id;
        self.remove_entity(id)
    }
    pub fn remove_entity(&mut self, id: Entity) -> Result<()> {
        ensure!(self.0.get::<Bookmark>(id).is_some(), "该节点不是已记机位");
        Transforms.delete_branch(self.0, id, |_, _| Ok(()))
    }
    pub fn set_active(&mut self, camera: Orbit, aspect: f32) -> Result<()> {
        let mut frame = Frame::capture(camera, aspect)?;
        let display = crate::display::current(self.0);
        let mut state = self.0.get_resource_or_init::<ViewState>();
        frame.clips = state.current.clone();
        frame.display = Some(display);
        state.active = Some(frame);
        Ok(())
    }
}

/// 仅供文件交换及离线批处理。不是 ECS 资源，不参与实体查询或编辑。
#[derive(Default, Clone, Serialize)]
pub struct ViewSnapshot {
    pub(crate) active: Option<Frame>,
    pub(crate) shots: Vec<Frame>,
    #[serde(skip)]
    current: ClipSet,
    // 归档时的当前显示状态；活动帧与新建书签沿用它。
    #[serde(skip)]
    display: u64,
}

impl ViewSnapshot {
    pub(crate) fn capture(
        w: &World,
        indices: &std::collections::HashMap<Entity, usize>,
    ) -> Result<Self> {
        let views = Views::read(w);
        let shots = views
            .shots()
            .into_iter()
            .map(|shot| {
                let mut frame = shot.frame()?;
                frame.node = Some(*indices.get(&shot.id).context("机位未归档")?);
                Ok(frame)
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            active: views.active(),
            shots,
            current: views.current_clips().clone(),
            display: crate::display::current(w),
        })
    }
    pub fn active(&self) -> Option<Frame> {
        self.active.clone()
    }
    pub fn shots(&self) -> &[Frame] {
        &self.shots
    }

    pub fn remember(&mut self, camera: Orbit, aspect: f32) -> Result<()> {
        let mut frame = Frame::capture(camera, aspect)?;
        frame.clips = self.current.clone();
        frame.display = Some(self.display);
        self.shots.push(frame);
        Ok(())
    }

    /// 界面和命令均从 1 开始编号，删除后连续重排。
    pub fn shot(&self, number: usize) -> Result<Frame> {
        number
            .checked_sub(1)
            .and_then(|i| self.shots.get(i))
            .cloned()
            .context("机位编号不存在")
    }
    pub fn set_active(&mut self, camera: Orbit, aspect: f32) -> Result<()> {
        let mut frame = Frame::capture(camera, aspect)?;
        frame.clips = self.current.clone();
        frame.display = Some(self.display);
        self.active = Some(frame);
        Ok(())
    }

    /// 只用于新解码的场景。关联已有节点；旧文件仅含标准 Camera 时才补建根节点。
    pub(crate) fn install(self, w: &mut World, nodes: &[Entity]) -> Result<()> {
        let parents: std::collections::HashSet<_> = if self.shots.iter().any(|s| s.node.is_some()) {
            w.query::<&Node>()
                .iter(w)
                .filter_map(|n| n.parent)
                .collect()
        } else {
            Default::default()
        };
        for (i, frame) in self.shots.into_iter().enumerate() {
            let order = i as u64 + 1;
            if let Some(index) = frame.node {
                let id = *nodes.get(index).context("机位关联节点越界")?;
                let node = w.get::<Node>(id).context("机位关联节点不存在")?;
                ensure!(
                    !parents.contains(&id)
                        && w.get::<Bookmark>(id).is_none()
                        && w.get::<crate::scene::Geometry>(id).is_none()
                        && crate::transforms::clips::clip(w, id).is_none(),
                    "机位需要独立的叶节点"
                );
                camera_frame(node.global)?;
                w.entity_mut(id).insert(Bookmark::new(&frame, order));
            } else {
                w.spawn(Bookmark::bundle(&frame, order));
            }
        }
        let opening = self
            .active
            .as_ref()
            .map(|v| v.clips.clone())
            .unwrap_or_default();
        w.insert_resource(ViewState {
            active: self.active,
            current: ClipSet::default(),
            recalled: None,
        });
        crate::transforms::clips::select(w, opening)?;
        // 旧档没有显示状态：默认状态承载活动视图的裁剪选择，旧机位各建独立状态。
        crate::display::adopt_legacy(w);
        let current = crate::display::current(w);
        if let Some(mut view) = w.get_resource_mut::<ViewState>()
            && let Some(frame) = &mut view.active
        {
            frame.display = Some(current);
        }
        Ok(())
    }
}

impl Document {
    /// 仅用于命令行显式覆盖待导出的机位，不在编辑中的文档上重置历史。
    pub fn replace_views_for_export(&mut self, views: ViewSnapshot) -> Result<()> {
        let ids: Vec<_> = self.views().shots().into_iter().map(|s| s.id).collect();
        for id in ids {
            self.world.despawn(id);
        }
        views.install(&mut self.world, &[])
    }
    pub fn frame_visibility(
        &mut self,
        frame: &Frame,
    ) -> Result<Option<crate::clipping::Visibility>> {
        // 离线机位按自己绑定的显示状态求隐藏集，不借用活动视图的掩码。
        let hidden = crate::display::hidden_for(&self.world, frame.display);
        crate::transforms::clips::snapshot_for(&mut self.world, frame.clips(), hidden)
    }
    /// 单独求值指定书签，供离线预览使用。无需创建活动相机或污染当前视口历史。
    pub fn shot_visibility(
        &mut self,
        shot: Option<usize>,
    ) -> Result<Option<crate::clipping::Visibility>> {
        let (scope, state) = match shot {
            None => (self.views().current_clips().clone(), None),
            Some(i) => {
                let frame = self.views().shot(i)?;
                (frame.clips, frame.display)
            }
        };
        let hidden = crate::display::hidden_for(&self.world, state);
        crate::transforms::clips::snapshot_for(&mut self.world, &scope, hidden)
    }
    pub fn views(&self) -> Views<'_> {
        Views::read(&self.world)
    }
    pub fn views_mut(&mut self) -> ViewEdit<'_> {
        ViewEdit::new(&mut self.world)
    }
}
