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

#[test]
fn pipeline_cache_fallback_is_per_user_unless_path_is_explicit() {
    use std::io::ErrorKind;
    let try_paths = |explicit, error: ErrorKind, user_writable: bool| {
        let mut tried = Vec::new();
        let result = select_cache(
            "primary".into(),
            explicit,
            || Some("user".into()),
            || Some("portable".into()),
            |path| {
                tried.push(path.to_owned());
                if path == Path::new("primary") || (!user_writable && path == Path::new("user")) {
                    Err(std::io::Error::from(error))
                } else {
                    Ok(())
                }
            },
        );
        (result, tried.len())
    };
    let denied = ErrorKind::PermissionDenied;
    assert_eq!(try_paths(false, denied, true), (Some("user".into()), 2));
    assert_eq!(
        try_paths(false, denied, false),
        (Some("portable".into()), 3)
    );
    assert_eq!(try_paths(true, denied, true), (None, 1));
    assert_eq!(try_paths(false, ErrorKind::InvalidInput, true), (None, 1));
}
