//! 每版只保存一份显示结果；原生版另有线性底片。GPU 只保留同版缩略。
//! 文件匿名创建，随最后一个持有者释放。并发保存不能共享可变文件偏移。
use super::*;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    sync::{Mutex, MutexGuard},
};

pub(super) struct Disk {
    pub(super) size: [u32; 2],
    pub(super) preview: [u32; 2],
    linear: Option<Mutex<File>>,
    display: Mutex<File>,
}

fn scaled([w, h]: [u32; 2], limit: u32) -> [u32; 2] {
    let longest = w.max(h);
    if longest <= limit {
        return [w, h];
    }
    [w, h].map(|s| ((s * limit + longest / 2) / longest).max(1))
}

// 先导的视锥覆盖全画幅，工作尺寸绝不能跟块边长或遍历顺序走。
pub(crate) fn pilot_size(full: [u32; 2]) -> [u32; 2] {
    scaled(full, 768)
}

pub(super) fn read_rows(
    rows: &mut File,
    width: u32,
    y: u32,
    strip: &mut [[f32; 4]],
) -> std::io::Result<()> {
    rows.seek(SeekFrom::Start(u64::from(y) * u64::from(width) * 16))?;
    rows.read_exact(bytemuck::cast_slice_mut(strip))
}

impl Disk {
    pub(super) fn has_linear(&self) -> bool {
        self.linear.is_some()
    }

    pub(super) fn linear(&self) -> Result<MutexGuard<'_, File>> {
        self.linear
            .as_ref()
            .context("增强显示版没有线性底片")?
            .lock()
            .map_err(|_| anyhow::anyhow!("线性成片读取中断"))
    }

    pub(super) fn display(&self) -> Result<MutexGuard<'_, File>> {
        self.display
            .lock()
            .map_err(|_| anyhow::anyhow!("显示成片读取中断"))
    }

    pub(super) fn strips(&self, write: &mut dyn FnMut(u32, &[u8]) -> Result<()>) -> Result<()> {
        let [w, h] = self.size;
        let mut input = self.display()?;
        input.rewind()?;
        let stride = w as usize * 4;
        let mut bytes = vec![0; stride * 128];
        for y in (0..h).step_by(128) {
            let band = &mut bytes[..stride * (h - y).min(128) as usize];
            input.read_exact(band)?;
            write(y, band)?;
        }
        Ok(())
    }

    pub(super) fn develop(
        core: &LiveCore,
        plan: &RenderPlan,
        mut linear: File,
        frame: u32,
        exposure: DisplayExposure,
        scratch: &std::path::Path,
    ) -> Result<Arc<Pixels>> {
        let mut display = DisplayWriter::new(plan.size, scratch)?;
        plan.profile.optics.develop(
            &core.g,
            plan.size,
            frame,
            exposure,
            |first, strip| Ok(read_rows(&mut linear, plan.size[0], first, strip)?),
            |first, bytes| display.write(first, bytes),
        )?;
        display.finish(core, Some(linear))
    }
}

/// 原生显影与后期拼接共用顺序写出、等比例预览和完整性检查。
pub(super) struct DisplayWriter {
    size: [u32; 2],
    preview: [u32; 2],
    display: File,
    preview_bytes: Vec<u8>,
    next: u32,
    py: u32,
}

impl DisplayWriter {
    pub(super) fn new(size: [u32; 2], scratch: &std::path::Path) -> Result<Self> {
        let preview = scaled(size, 2048);
        Ok(Self {
            size,
            preview,
            display: tempfile::tempfile_in(scratch).context("无法创建显示成片临时文件")?,
            preview_bytes: vec![0; (preview[0] * preview[1] * 4) as usize],
            next: 0,
            py: 0,
        })
    }

    pub(super) fn write(&mut self, first: u32, bytes: &[u8]) -> Result<()> {
        let [w, h] = self.size;
        let [pw, ph] = self.preview;
        // 全局像素中心不受条带切分影响。
        let source = |p: u32, small: u32, full: u32| (2 * p + 1) * full / (2 * small);
        let pitch = (4 * w) as usize;
        ensure!(
            first == self.next && bytes.len().is_multiple_of(pitch),
            "显影条带不连续"
        );
        self.next += (bytes.len() / pitch) as u32;
        ensure!(self.next <= h, "显影条带超出画幅");
        self.display.write_all(bytes)?;
        while self.py < ph && source(self.py, ph, h) < self.next {
            let offset = (source(self.py, ph, h) - first) as usize * pitch;
            let src = &bytes[offset..offset + pitch];
            let i = (self.py * pw * 4) as usize;
            let dst = &mut self.preview_bytes[i..i + (pw * 4) as usize];
            if pw == w {
                dst.copy_from_slice(src);
            } else {
                for (x, out) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let j = source(x as u32, pw, w) as usize * 4;
                    out.copy_from_slice(&src[j..j + 4]);
                }
            }
            self.py += 1;
        }
        Ok(())
    }

    pub(super) fn finish(self, core: &LiveCore, linear: Option<File>) -> Result<Arc<Pixels>> {
        ensure!(
            self.next == self.size[1] && self.py == self.preview[1],
            "显影没有覆盖整幅画面"
        );
        let mut pixels = Pixels::allocate(&core.g.device, self.preview, false);
        core.g
            .queue
            .write_buffer(&pixels.display, 0, &self.preview_bytes);
        pixels.disk = Some(Disk {
            size: self.size,
            preview: self.preview,
            linear: linear.map(Mutex::new),
            display: Mutex::new(self.display),
        });
        Ok(Arc::new(pixels))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_matches_small_sensor_and_preserves_long_edge() {
        assert_eq!(scaled([2048, 1152], 2048), [2048, 1152]);
        assert_eq!(scaled([11520, 20480], 2048), [1152, 2048]);
        assert_eq!(pilot_size([20480, 11520]), [768, 432]);
        assert_eq!(pilot_size([1, 32768]), [1, 768]);
    }
}
