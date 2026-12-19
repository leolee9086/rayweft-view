use super::{TileLayout, TiledExr};
use anyhow::Result;

#[test]
fn exr_rejects_invalid_tiles() -> Result<()> {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let layout = TileLayout::new([5, 5], 4, 1)?;
    let mut out = TiledExr::new(&d.path().join("test.exr"), layout)?;
    let data = [0.; 108];
    let last = layout.region(3).unwrap();
    assert_eq!(last.extent(), [1, 1]);
    assert!(layout.region(4).is_none());
    assert!(out.push(last, &data[..107]).is_err());
    assert!(
        out.push(TileLayout::new([6, 6], 4, 1)?.region(3).unwrap(), &data)
            .is_err()
    );
    out.push(last, &data)?;
    assert!(out.push(last, &data).is_err());
    assert!(out.finish().is_err());
    Ok(())
}
