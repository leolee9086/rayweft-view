//! 一个版本只有一份全幅线性底片和一份全幅显示结果。GPU 只保留同版缩略。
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
    linear: Mutex<File>,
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
    pub(super) fn linear(&self) -> Result<MutexGuard<'_, File>> {
        self.linear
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
        let [w, h] = plan.size;
        let preview = scaled(plan.size, 2048);
        let [pw, ph] = preview;
        let mut display = tempfile::tempfile_in(scratch).context("无法创建显示成片临时文件")?;
        let mut preview_bytes = vec![0; (pw * ph * 4) as usize];
        let mut next = 0;
        let mut py = 0;
        // 只在显影后的 BGRA 上做像素中心取样；原尺寸预览逐字节直接复制。
        let source = |p: u32, small: u32, full: u32| (2 * p + 1) * full / (2 * small);
        plan.profile.optics.develop(
            &core.g,
            plan.size,
            frame,
            exposure,
            |first, strip| Ok(read_rows(&mut linear, w, first, strip)?),
            |first, bytes| {
                let pitch = (4 * w) as usize;
                ensure!(first == next && bytes.len() % pitch == 0, "显影条带不连续");
                next += (bytes.len() / pitch) as u32;
                ensure!(next <= h, "显影条带超出画幅");
                display.write_all(bytes)?;
                while py < ph && source(py, ph, h) < next {
                    let offset = (source(py, ph, h) - first) as usize * pitch;
                    let src = &bytes[offset..offset + pitch];
                    let i = (py * pw * 4) as usize;
                    let dst = &mut preview_bytes[i..i + (pw * 4) as usize];
                    if pw == w {
                        dst.copy_from_slice(src);
                    } else {
                        for (x, out) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                            let j = source(x as u32, pw, w) as usize * 4;
                            out.copy_from_slice(&src[j..j + 4]);
                        }
                    }
                    py += 1;
                }
                Ok(())
            },
        )?;
        ensure!(next == h && py == ph, "显影没有覆盖整幅画面");
        let mut pixels = Pixels::allocate(&core.g.device, preview, false);
        core.g
            .queue
            .write_buffer(&pixels.display, 0, &preview_bytes);
        pixels.disk = Some(Self {
            size: plan.size,
            preview,
            linear: Mutex::new(linear),
            display: Mutex::new(display),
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
