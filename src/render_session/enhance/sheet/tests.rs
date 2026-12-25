//! 用全局坐标作为不重复的首击位模式，和按整幅行序构造的期望值比对。
use super::*;
use crate::render_session::enhance::{Grid, TileGuide, TileSpec};

fn segment(work: [u32; 2], grid: [u32; 2], edge: Option<u32>, reverse: bool) -> Schedule {
    Schedule {
        enhancement: None,
        pilot_frames: 0,
        pilot_size: [0; 2],
        edge,
        work,
        grid,
        reverse,
        first_frame: 0,
        frames: 1,
    }
}

fn sample(x: u32, y: u32) -> [u8; 4] {
    ((y << 16) | x).to_le_bytes()
}

fn capture(full: [u32; 2], s: &Schedule) -> Result<Sheet> {
    let file = tempfile::tempfile()?;
    let mut writer = Writer::new(file, full, s)?;
    let mut core = Vec::with_capacity(writer.max_bytes() as usize);
    let mut previous = None;
    for completed in 1..=s.grid[0] * s.grid[1] {
        let slot = writer.next(u64::from(completed))?;
        let [x, y] = slot.spans;
        let pos = (y.start, x.start);
        if let Some(last) = previous {
            assert!(if s.reverse { pos < last } else { pos > last });
        }
        previous = Some(pos);
        core.clear();
        for j in y.start..y.end {
            for i in x.start..x.end {
                core.extend(sample(i, j));
            }
        }
        slot.append(&core)?;
    }
    let sheet = writer.finish()?;
    assert_eq!(sheet.file.metadata()?.len(), byte_count(full, 4));
    Ok(sheet)
}

fn check(sheet: &mut Sheet, origin: [u32; 2], work: [u32; 2], temp: &mut [u8]) -> Result<()> {
    temp.fill(0xff);
    sheet.read(origin, work, temp)?;
    let [x, y] = origin;
    let w = work[0];
    for (i, pixel) in temp[..sheet.bytes(work) as usize]
        .chunks_exact(sheet.stride as usize)
        .enumerate()
    {
        let expected = sample(x + i as u32 % w, y + i as u32 / w);
        for &lane in pixel.as_chunks::<4>().0 {
            assert_eq!(lane, expected);
        }
    }
    Ok(())
}

#[test]
fn packed_guide_recovers_overlaps_odd_tails_and_both_orders() -> Result<()> {
    // 显式小核心的重复原点会合并。自动网格的两轴核心大小也并不相同。
    let full = [775, 597];
    let spec = TileSpec {
        limit: [384, 336],
        alignment: 8,
        halo: 32,
        blend: 32,
        guide: TileGuide::FirstDistance,
    };
    let grid = Grid::new(full, spec)?;
    let mut temp = vec![0; byte_count(grid.work(), 16) as usize];
    for reverse in [false, true] {
        // 128 边 + 两侧 96 像素邻域。量化后工作窗 327×333。
        for plan in [
            segment([327, 333], [6, 4], Some(128), reverse),
            segment([431, 405], [3, 2], None, reverse),
            segment(full, [1, 1], None, reverse),
        ] {
            let mut sheet = capture(full, &plan)?;
            for i in 0..grid.count().into_iter().product() {
                let origin = grid.spans(i).map(|s| s.origin);
                check(&mut sheet, origin, grid.work(), &mut temp)?;
            }
            check(&mut sheet, [774, 596], [1, 1], &mut temp[..16])?;
            check(&mut sheet, [127, 127], [3, 259], &mut temp)?;
        }
    }
    Ok(())
}

#[test]
fn linear_stays_row_major_and_short_reads_fail() -> Result<()> {
    let full = [129, 71];
    let mut file = tempfile::tempfile()?;
    for j in 0..full[1] {
        for i in 0..full[0] {
            file.write_all(&sample(i, j).repeat(4))?;
        }
    }
    let mut sheet = Sheet::linear(file, full);
    let mut temp = vec![0; sheet.bytes(full) as usize];
    check(&mut sheet, [0, 0], full, &mut temp)?;
    check(&mut sheet, [11, 4], [118, 67], &mut temp[..118 * 67 * 16])?;
    let mut guide = capture(full, &segment(full, [1, 1], None, true))?;
    guide.file.set_len(guide.bytes(full) - 1)?;
    assert!(guide.read([0, 0], full, &mut temp).is_err());
    Ok(())
}

#[test]
fn cannot_publish_repeated_skipped_or_incomplete_cores() -> Result<()> {
    let mut writer = Writer::new(
        tempfile::tempfile()?,
        [504, 65],
        &segment([352, 65], [2, 1], None, true),
    )?;
    assert!(writer.next(0).is_err());
    assert!(writer.next(2).is_err());
    assert!(writer.next(1)?.append(&[0; 4]).is_err());
    let slot = writer.next(1)?;
    let bytes = byte_count(slot.spans.map(|s| s.end - s.start), 4);
    slot.append(&vec![0; bytes as usize])?;
    assert!(writer.next(1).is_err());
    assert!(writer.finish().is_err());
    Ok(())
}
