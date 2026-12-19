use super::*;
#[test]
fn edits_invalidate_scene_cache() -> Result<()> {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let files = ["模型.skp", "reader.exe", "api.dll"].map(|name| d.path().join(name));
    for file in &files {
        fs::write(file, b"initial")?;
    }
    let key = || identify(&files[0], &files[1], &files[2]);
    let mut prior = key()?;
    assert_eq!(prior, key()?);
    for file in &files {
        fs::write(file, b"new version")?;
        let changed = key()?;
        assert_ne!(changed, prior);
        prior = changed;
    }
    Ok(())
}
