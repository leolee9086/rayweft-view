//! 静帧分块后期。只有积分器持有时间历史；插件每窗读取同一份已封存的全幅数据。
mod grid;
mod guide;
mod sheet;
mod stitch;

use super::{paged::Schedule, *};
use grid::Grid;
pub(super) use guide::Capture;
use rayweft_render_device_api::{Guide, Tile, TileGuide, TileSpec};
use sheet::Sheet;
use std::{fs::File, path::Path};
use stitch::Stitch;

pub(crate) fn pass_size(pass: &dyn FramePass, full: [u32; 2], paged: bool) -> Result<[u32; 2]> {
    if !paged {
        return Ok(full);
    }
    Ok(layout(pass, full)?.0.work())
}

fn layout(pass: &dyn FramePass, full: [u32; 2]) -> Result<Layout> {
    let spec = pass.tile_spec().context("当前增强插件未声明静帧分块能力")?;
    Layout::new(full, spec)
}

pub(super) fn needs_capture(pass: &dyn FramePass, full: [u32; 2]) -> Result<bool> {
    Ok(layout(pass, full)?.0.spec.guide == TileGuide::FirstDistance)
}

fn byte_count([w, h]: [u32; 2], stride: u64) -> u64 {
    u64::from(w) * u64::from(h) * stride
}

fn buffer(d: &w::Device, label: &str, size: u64, usage: w::BufferUsages) -> w::Buffer {
    d.create_buffer(&w::BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | w::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// 线性与首击各自按来源定位，同一 CPU 窗依次供两次上传。
struct Plane {
    sheet: Sheet,
    target: w::Buffer,
}
impl Plane {
    fn new(d: &w::Device, sheet: Sheet, work: [u32; 2]) -> Self {
        let target = buffer(d, "静帧工作窗", sheet.bytes(work), w::BufferUsages::STORAGE);
        Self { sheet, target }
    }
    fn upload(
        &mut self,
        q: &w::Queue,
        grid: Grid,
        origin: [u32; 2],
        temp: &mut [u8],
    ) -> Result<()> {
        self.sheet.read(origin, grid.work(), temp)?;
        q.write_buffer(&self.target, 0, &temp[..self.target.size() as usize]);
        Ok(())
    }
}

/// 封版时保留实际使用的网格；对照从同一份对齐、奇数尾部和混合边界取样。
#[derive(Clone, Copy)]
pub(super) struct Layout(Grid);

impl Layout {
    pub(super) fn new(full: [u32; 2], spec: TileSpec) -> Result<Self> {
        Grid::new(full, spec).map(Self)
    }

    pub(super) fn cuts(self, axis: usize) -> impl Iterator<Item = u32> {
        let a = self.0.axes[axis];
        (1..a.count).map(move |i| a.span(i).start)
    }
}

impl serde::Serialize for Layout {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let grid = self.0;
        let mut s = serializer.serialize_struct("Enhancement", 4)?;
        s.serialize_field("work", &grid.work())?;
        s.serialize_field("grid", &grid.count())?;
        s.serialize_field("halo", &grid.spec.halo)?;
        s.serialize_field("blend", &grid.spec.blend)?;
        s.end()
    }
}

/// 只有最后一窗读回且拼接、缩略全部成功时才交出 Pixels。取消直接释放匿名文件。
pub(super) struct Pending {
    grid: Grid,
    index: u32,
    radiance: Plane,
    distance: Option<Plane>,
    temp: Vec<u8>,
    staging: w::Buffer,
    stitch: Stitch,
    display: disk::DisplayWriter,
    pub schedule: Schedule,
}

impl Pending {
    pub fn new(
        core: &LiveCore,
        pass: &dyn FramePass,
        full: [u32; 2],
        linear: File,
        capture: Option<Capture>,
        mut schedule: Schedule,
        scratch: &Path,
    ) -> Result<Self> {
        let layout = layout(pass, full)?;
        let grid = layout.0;
        ensure!(
            capture.is_some() == (grid.spec.guide == TileGuide::FirstDistance),
            "分块引导契约已改变"
        );
        let work = grid.work();
        schedule.enhancement = Some(layout);
        let distance = capture.map(Capture::finish).transpose()?;
        let d = &core.g.device;
        Ok(Self {
            grid,
            index: 0,
            radiance: Plane::new(d, Sheet::linear(linear, full), work),
            distance: distance.map(|sheet| Plane::new(d, sheet, work)),
            temp: vec![0; byte_count(work, 16) as usize],
            staging: pixels::staging(d, byte_count(work, 4)),
            stitch: Stitch::new(grid),
            display: disk::DisplayWriter::new(full, scratch)?,
            schedule,
        })
    }

    pub fn progress(&self) -> (u32, u32) {
        (self.index, self.grid.count().into_iter().product())
    }

    pub fn step(
        &mut self,
        core: &LiveCore,
        pass: &mut dyn FramePass,
        exposure: DisplayExposure,
    ) -> Result<bool> {
        let grid = self.grid;
        let spans = grid.spans(self.index);
        let origin = spans.map(|s| s.origin);
        let (d, q) = (&core.g.device, &core.g.queue);
        self.radiance.upload(q, grid, origin, &mut self.temp)?;
        let guide = if let Some(plane) = &mut self.distance {
            plane.upload(q, grid, origin, &mut self.temp)?;
            Guide::FirstDistance(plane.target.as_entire_binding())
        } else {
            Guide::None
        };
        let mut e = d.create_command_encoder(&Default::default());
        let source = Sources {
            radiance: self.radiance.target.as_entire_binding(),
            guide,
            tile: Some(Tile {
                full: grid.full(),
                core_origin: spans.map(|s| s.start),
                core_size: spans.map(|s| s.end - s.start),
            }),
            // 固定曝光不读测光缓冲；复用只读绑定，避免每窗分配占位。
            auto_exposure: self.radiance.target.as_entire_binding(),
            trace_size: grid.work(),
            film_origin: origin,
            exposure: exposure.display,
            automatic: false,
        };
        pass.encode(d, q, &mut e, source, true)?;
        q.submit([e.finish()]);
        let output = pass.submit(d, q)?.context("分块增强未提交本窗显示结果")?;
        ensure!(
            output.size() == self.staging.size()
                && output.usage().contains(w::BufferUsages::COPY_SRC),
            "增强输出应为完整工作窗的紧排 BGRA8"
        );
        pixels::transfer(
            d,
            q,
            d.create_command_encoder(&Default::default()),
            output,
            &self.staging,
            output.size(),
            |data| {
                self.stitch.push(grid, self.index, data, |first, bytes| {
                    self.display.write(first, bytes)
                })
            },
        )?;
        self.index += 1;
        Ok(self.index == self.progress().1)
    }

    pub fn finish(self, core: &LiveCore) -> Result<Arc<Pixels>> {
        self.display.finish(core, None)
    }
}
