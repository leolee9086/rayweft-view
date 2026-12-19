use super::*;

#[test]
fn cache_directory_is_scoped_and_retryable() -> Result<()> {
    let slot = Default::default();
    assert!(cache_root(&slot, || None).is_none());
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let root = dir.path().to_owned();
    assert_eq!(cache_root(&slot, || Some(root.clone())), Some(root.clone()));
    assert_eq!(cache_root(&slot, || panic!("不应重复探测")), Some(root));
    dir.close()?;
    assert!(cache_root(&slot, || None).is_none());
    Ok(())
}
