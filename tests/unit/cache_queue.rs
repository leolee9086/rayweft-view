use super::*;

fn record(pixel: u32, flags: u32) -> [u8; 96] {
    let mut raw = [0xff; 96];
    raw[..4].copy_from_slice(&pixel.to_le_bytes());
    raw[4..8].copy_from_slice(&flags.to_le_bytes());
    raw
}

#[test]
fn queue_preserves_bits_order_and_overlapping_flags() -> Result<()> {
    let mut q = Records::new([3, 2], 3, 6)?;
    let mut data = Vec::new();
    let first = [record(3, 0x101), record(0, 0x102)].concat();
    q.page(&first, &mut data)?;
    q.page(&record(5, 0x4103), &mut data)?;
    assert_eq!(
        data,
        [record(3, 0x101), record(0, 0x102), record(5, 0x4103)].concat()
    );
    assert_eq!((q.written, q.training, q.output), (3, 2, 2));
    let empty = Records::new([1, 1], 0, 1)?;
    assert_eq!((empty.written, empty.training, empty.output), (0, 0, 0));
    Ok(())
}

#[test]
fn reject_impossible_counts_truncation_and_cross_page_duplicates() -> Result<()> {
    assert!(Records::new([1, 2], 3, 4).is_err());
    assert!(Records::new([2, 2], 3, 2).is_err());
    assert!(Records::new([u32::MAX, 2], 1, 2).is_err());
    for row in [&record(0, 3)[..95], &record(4, 1), &record(0, 0x100)] {
        let mut q = Records::new([2, 2], 1, 4)?;
        let mut data = Vec::new();
        assert!(q.page(row, &mut data).is_err());
        assert!(data.is_empty());
    }
    let mut q = Records::new([2, 2], 2, 4)?;
    let mut data = Vec::new();
    q.page(&record(2, 1), &mut data)?;
    assert!(q.page(&record(2, 2), &mut data).is_err());
    assert_eq!(data, record(2, 1));
    Ok(())
}
