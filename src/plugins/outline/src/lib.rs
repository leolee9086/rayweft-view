//! 编辑器选择线。层级变化时拆分原有实例区间，视图变化时渲染可见面；
//! 静止帧只混合一张覆盖率图。既不遍历三角形，也不要求模型拓扑封闭。
mod frame;
mod gpu;
mod region;
pub mod vector;
mod veil;
use cordis::{Context, Plugin, Service, service::ServicePublishError};
pub use frame::{Frame, FrameStyle};
use rayweft_render_device_api::{Pipelines, geometry::Batch};
pub use region::{Box3, Footprint, MAX_BOXES, Region};
use std::sync::Arc;
pub use veil::{Veil, VeilScene};
use wgpu as w;

pub struct OutlinePlugin;
pub struct Outlines;
impl Service for Outlines {
    const NAME: &'static str = "rayweft/outline";
}
impl Plugin for OutlinePlugin {
    type Config = ();
    type Input = ();
    type PrepareError = std::convert::Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Self::PrepareError> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), Self::ApplyError> {
        let _service = ctx.provide(Arc::new(Outlines))?;
        Ok(())
    }
}
impl Outlines {
    pub fn layer(&self) -> Layer {
        Layer::default()
    }
}

/// 视口墨色与遮挡策略。只有普通选区可透出淡线，编辑提示仍仅显示可见部分。
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    #[default]
    Selection,
    Candidate,
    Include,
    Exclude,
}

impl Ink {
    fn linear_rgb(self) -> [f32; 3] {
        match self {
            Self::Selection => [0.; 3],
            Self::Candidate => [0.035, 0.65, 1.],
            Self::Include => [0.08, 0.95, 0.34],
            Self::Exclude => [1., 0.09, 0.54],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub ink: Ink,
    /// 线宽为完整的物理像素宽度，与相机及工作画幅无关。
    pub contour: f32,
    pub crease: f32,
    pub contour_opacity: f32,
    pub crease_opacity: f32,
    pub angle: f32,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            ink: Ink::Selection,
            contour: 2.1,
            crease: 1.25,
            contour_opacity: 1.,
            crease_opacity: 0.88,
            angle: 35.,
        }
    }
}

impl Style {
    pub fn enabled(&self) -> bool {
        (self.contour > 0. && self.contour_opacity > 0.)
            || (self.crease > 0. && self.crease_opacity > 0.)
    }
    pub fn controls(&mut self, ui: &mut egui::Ui) {
        use egui::Slider;
        ui.strong("选中模型描边");
        let s = self;
        ui.add(
            Slider::new(&mut s.contour, 0.0..=3.0)
                .text("轮廓宽度")
                .suffix(" px"),
        );
        ui.add(Slider::new(&mut s.contour_opacity, 0.0..=1.0).text("轮廓强度"));
        ui.add(
            Slider::new(&mut s.crease, 0.0..=3.0)
                .text("折棱宽度")
                .suffix(" px"),
        );
        ui.add(Slider::new(&mut s.crease_opacity, 0.0..=1.0).text("折棱强度"));
        ui.add(
            Slider::new(&mut s.angle, 5.0..=90.0)
                .text("最小折角")
                .suffix("°"),
        );
        ui.small("宽度设为 0 即关闭该层。描边不会写入出图。");
        if ui.button("恢复描边默认值").clicked() {
            *s = Default::default();
        }
    }
}
#[derive(Default)]
struct Partition {
    front: Vec<Batch>,
    rest: Vec<Batch>,
}
impl Partition {
    // 对重复实例仅在选中状态改变处截断 draw；一个槽可被多个材质批次引用。
    fn new(batches: &[Batch], mut selected: Vec<u32>) -> Self {
        selected.sort_unstable();
        let mut out = Self::default();
        for batch in batches {
            let mut start = batch.instances.start;
            let end = batch.instances.end;
            let i = selected.partition_point(|&v| v < start);
            let j = selected.partition_point(|&v| v < end);
            for run in selected[i..j].chunk_by(|a, b| *a + 1 == *b) {
                if start < run[0] {
                    out.rest.push(Batch {
                        instances: start..run[0],
                        ..batch.clone()
                    });
                }
                start = run.last().unwrap() + 1;
                out.front.push(Batch {
                    instances: run[0]..start,
                    ..batch.clone()
                });
            }
            if start < end {
                out.rest.push(Batch {
                    instances: start..end,
                    ..batch.clone()
                });
            }
        }
        out
    }
}

/// 宿主仅提供已上传的几何和材质绑定，无需重新上传法线、顶点或贴图。
pub trait Raster {
    fn draw_batches(&self, pass: &mut w::RenderPass, index: usize, batches: &[Batch]);
}

#[derive(Clone, Copy, PartialEq)]
pub struct Camera {
    pub view: glam::Mat4,
    /// 与宿主预览共用反向无限远透视，深度严格正比于 1/w。
    pub projection: glam::Mat4,
}
pub struct Scene<'a> {
    pub pipelines: &'a Pipelines,
    pub queue: &'a w::Queue,
    pub raster: &'a dyn Raster,
    pub format: w::TextureFormat,
    pub size: [u32; 2],
    pub camera: Camera,
    pub style: Style,
}

#[derive(Default)]
struct Selection {
    parts: Vec<Partition>,
    blockers: bool,
    visible: bool,
}

#[derive(Default)]
pub struct Layer {
    selection: Selection,
    gpu: Option<gpu::Renderer>,
    camera: Option<Camera>,
    dirty: Dirty,
}
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Dirty {
    front: bool,
    rest: bool,
}
impl Dirty {
    pub const BOTH: Self = Self {
        front: true,
        rest: true,
    };
}

impl Layer {
    /// 实际录制次数（选中层、遮挡层、符号求解），不包含静帧合成。
    pub fn recordings(&self) -> [u64; 3] {
        self.gpu.as_ref().map_or([0; 3], |g| g.recordings)
    }
    pub fn changed(&mut self) {
        self.dirty = Dirty::BOTH;
    }
    pub fn moved(&mut self, selected: bool) {
        if selected {
            self.dirty.front = true;
        } else {
            self.dirty.rest = true;
        }
    }
    pub fn release(&mut self) {
        if let Some(g) = &mut self.gpu {
            g.release();
        }
        self.changed();
    }
    pub fn bytes(&self) -> u64 {
        self.gpu.as_ref().map_or(0, gpu::Renderer::bytes)
    }
    pub fn replace<'a>(&mut self, meshes: impl Iterator<Item = (&'a [Batch], Vec<u32>)>) {
        self.selection.parts.clear();
        self.selection
            .parts
            .extend(meshes.map(|(b, s)| Partition::new(b, s)));
        self.selection.blockers = self.selection.parts.iter().any(|p| !p.rest.is_empty());
        self.selection.visible = self.selection.parts.iter().any(|p| !p.front.is_empty());
        self.changed();
        if !self.selection.visible {
            self.release();
        }
    }
    pub fn active(&self, style: Style) -> bool {
        self.selection.visible && style.enabled()
    }
    pub fn draw(
        &mut self,
        scene: Scene,
        footprint: &Footprint,
        encoder: &mut w::CommandEncoder,
        color: &w::TextureView,
    ) {
        if !self.active(scene.style) {
            self.release();
            return;
        }
        if self.gpu.as_ref().is_none_or(|g| g.format != scene.format) {
            self.gpu = Some(gpu::Renderer::new(scene.pipelines, scene.format));
        }
        if self.camera != Some(scene.camera) {
            self.dirty = Dirty::BOTH;
        }
        self.gpu.as_mut().unwrap().encode(
            &scene,
            &self.selection,
            footprint,
            encoder,
            color,
            std::mem::take(&mut self.dirty),
        );
        self.camera = Some(scene.camera);
    }
}

#[cfg(test)]
mod tests;
