//! 随场景保存的世界机位。Orbit 还含导航半径，不能把它当成跨模型的数据格式。
use super::{ClipSet, Orbit};
use crate::scene::Document;
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Resource, World};
use glam::{Mat4, Quat};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Frame {
    pub eye: [f32; 3],
    pub orientation: [f32; 4],
    pub orbit_distance: f32,
    pub vertical_fov: f32,
    #[serde(rename = "near_clip", serialize_with = "serialize_near")]
    clip: crate::clipping::ClipVolume,
    pub aspect_ratio: f32,
    // 文档内的实体号只在运行时生效，交换层负责映射到稳定路径。
    #[serde(skip)]
    pub(crate) clips: ClipSet,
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

    pub fn capture(camera: Orbit, aspect: f32) -> Result<Self> {
        ensure!(aspect.is_finite() && aspect > 0., "无效机位画幅");
        let frame = Self {
            eye: camera.eye().to_array(),
            orientation: camera.rotation().to_array(),
            orbit_distance: camera.distance(),
            vertical_fov: camera.vertical_fov(),
            clip: camera.clip(),
            aspect_ratio: aspect,
            clips: ClipSet::default(),
        };
        // 也拦截导航计算溢出；不把不可重开的机位写进文件。
        frame.restore(camera)?;
        Ok(frame)
    }

    /// 只继承当前模型的导航尺度。不得从 yaw/pitch 重建带滚转的镜头。
    pub fn restore(&self, base: Orbit) -> Result<Orbit> {
        base.with_vertical_fov(self.vertical_fov)?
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
            && self.clip == camera.clip()
    }
}

/// 文档内的原始开场机位与有序书签。窗口导航由活动相机负责，保存时才拍下它的最新姿态。
#[derive(Default, Resource, Clone, Serialize)]
pub struct Views {
    pub(crate) active: Option<Frame>,
    pub(crate) shots: Vec<Frame>,
    /// 与活动相机一起切换；不是开场快照，也不能从某个书签编号反推。
    #[serde(skip)]
    pub(crate) current: ClipSet,
}

impl Views {
    pub fn active(&self) -> Option<Frame> {
        self.active.clone()
    }
    pub fn shots(&self) -> &[Frame] {
        &self.shots
    }

    pub fn remember(&mut self, camera: Orbit, aspect: f32) -> Result<()> {
        let mut frame = Frame::capture(camera, aspect)?;
        frame.clips = self.current.clone();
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

    pub fn remove(&mut self, number: usize) -> Result<()> {
        self.shot(number)?;
        self.shots.remove(number - 1);
        Ok(())
    }

    pub fn initial(&self, fit: Orbit, shot: Option<usize>) -> Result<Orbit> {
        self.selected(shot)?.map_or(Ok(fit), |v| v.restore(fit))
    }

    pub fn selected(&self, shot: Option<usize>) -> Result<Option<Frame>> {
        match shot {
            Some(i) => Ok(Some(self.shot(i)?)),
            None => Ok(self.active()),
        }
    }

    pub fn set_active(&mut self, camera: Orbit, aspect: f32) -> Result<()> {
        let mut frame = Frame::capture(camera, aspect)?;
        frame.clips = self.current.clone();
        self.active = Some(frame);
        Ok(())
    }

    pub fn current_clips(&self) -> &ClipSet {
        &self.current
    }

    pub(crate) fn read(w: &World) -> &Self {
        static EMPTY: Views = Views {
            active: None,
            shots: Vec::new(),
            current: ClipSet::SCENE,
        };
        w.get_resource::<Self>().unwrap_or(&EMPTY)
    }
}

impl Document {
    /// 单独求值指定书签，供离线预览使用。无需创建活动相机或污染当前视口历史。
    pub fn shot_visibility(
        &mut self,
        shot: Option<usize>,
    ) -> Result<Option<crate::clipping::Visibility>> {
        let scope = match shot {
            None => self.views().current_clips().clone(),
            Some(i) => self.views().shot(i)?.clips,
        };
        crate::transforms::clips::snapshot(&mut self.world, &scope)
    }

    pub fn views(&self) -> &Views {
        Views::read(&self.world)
    }
    pub fn views_mut(&mut self) -> &mut Views {
        self.world.init_resource::<Views>();
        self.world.resource_mut::<Views>().into_inner()
    }
}
