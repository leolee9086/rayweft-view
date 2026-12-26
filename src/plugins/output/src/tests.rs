use super::*;

#[test]
fn auto_names_survive_a_collision_during_encoding_without_encoding_twice() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = dir.path().join("首选.png");
    let second = dir.path().join("次选.png");
    let last = dir.path().join("可用.png");
    fs::write(&second, b"older")?;
    let actual = publish_available(first.clone(), [second.clone(), last.clone()], |out| {
        out.write_all(b"ours")?;
        // 在编码结束、尚未发布的间隙，另一个任务占用了本来空闲的首选名。
        assert!(!first.try_exists()?);
        fs::write(&first, b"theirs")?;
        Ok(())
    })?;
    assert_eq!(actual, last);
    assert_eq!(fs::read(actual)?, b"ours");
    assert_eq!(fs::read(&first)?, b"theirs");
    assert_eq!(fs::read(&second)?, b"older");
    assert_eq!(dir.path().read_dir()?.count(), 3);
    Ok(())
}

#[test]
fn auto_names_never_retry_encoder_errors_or_escape_the_output_directory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = dir.path().join("首选.png");
    let unused = std::iter::from_fn(|| panic!("不应尝试备用名称"));
    let err = publish_available(first.clone(), unused, |out| {
        out.write_all(b"partial")?;
        // 编码器也可能返回同名错误；只有实际发布阶段的同名才允许换名。
        Err(std::io::Error::from(ErrorKind::AlreadyExists).into())
    })
    .unwrap_err();
    assert_eq!(
        err.downcast_ref::<std::io::Error>().unwrap().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(dir.path().read_dir()?.count(), 0);

    fs::write(&first, b"original")?;
    let other = tempfile::tempdir()?;
    let outside = other.path().join("不应出现.png");
    assert!(publish_available(first.clone(), [outside.clone()], |_| Ok(())).is_err());
    assert!(!outside.try_exists()?);
    // 以有限的哨兵防止错误实现让整个测试永久等待。
    let mut names = std::iter::repeat_n(first.clone(), 64);
    assert!(publish_available(first.clone(), &mut names, |_| Ok(())).is_err());
    assert!(names.next().is_some());
    assert_eq!(fs::read(first)?, b"original");
    assert_eq!(dir.path().read_dir()?.count(), 1);
    Ok(())
}

#[test]
fn same_original_cannot_commit_twice_while_other_targets_are_independent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("相同.exr");
    let other = dir.path().join("其它.exr");
    for p in [&path, &other] {
        fs::write(p, b"before")?;
    }
    let a = approve(&path)?;
    let b = approve(&path)?;
    let claim = Commit::begin(a.original.as_ref().unwrap().identity)?;
    assert!(store(&a).is_err());
    store(&approve(&other)?)?;
    assert_eq!(fs::read(&path)?, b"before");
    drop(claim);
    store(&b)?;
    assert!(store(&a).is_err());
    assert_eq!(fs::read(&path)?, b"replacement");
    Ok(())
}

fn approve(path: &Path) -> Result<Target> {
    let Selection::Ready(mut targets) = Target::select(vec![path.to_owned()], |collision| {
        assert_eq!(collision, [path]);
        Ok(Decision::Replace)
    })?
    else {
        anyhow::bail!("缺少目标")
    };
    Ok(targets.remove(0))
}

fn store(target: &Target) -> Result<()> {
    target.publish(|f| Ok(f.write_all(b"replacement")?))
}

#[test]
fn failed_encoding_keeps_original_and_allows_an_explicit_retry() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("柜体.usdz");
    fs::write(&path, b"original")?;
    assert!(Target::new_file(&path).is_err());
    let target = approve(&path)?;
    let err = target
        .publish::<()>(|f| {
            f.write_all(b"truncated")?;
            assert_eq!(fs::read(&path)?, b"original");
            anyhow::bail!("模拟编码失败")
        })
        .unwrap_err();
    assert_eq!(err.to_string(), "模拟编码失败");
    assert_eq!(folder.path().read_dir()?.count(), 1);
    assert_eq!(fs::read(&path)?, b"original");
    store(&approve(&path)?)?;
    assert_eq!(fs::read(&path)?, b"replacement");
    assert!(store(&target).is_err());
    Ok(())
}

#[test]
fn concurrent_edits_and_late_collisions_keep_the_other_writer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = ["a.png", "b.png", "c.png"].map(|name| dir.path().join(name));
    fs::write(&paths[0], b"original")?;
    fs::write(&paths[1], b"original")?;
    let Selection::Ready(targets) = Target::select(paths.to_vec(), |p| {
        assert_eq!(p, [&paths[0], &paths[1]]);
        Ok(Decision::Replace)
    })?
    else {
        anyhow::bail!("缺少目标")
    };
    fs::write(&paths[0], b"newer")?;
    fs::rename(&paths[1], dir.path().join("moved"))?;
    fs::write(&paths[1], b"parallel")?;
    fs::write(&paths[2], b"newly created")?;
    for t in &targets {
        assert!(store(t).is_err());
    }
    assert_eq!(fs::read(&paths[0])?, b"newer");
    assert_eq!(fs::read(&paths[1])?, b"parallel");
    assert_eq!(fs::read(&paths[2])?, b"newly created");
    Ok(())
}

#[test]
fn cancelled_or_rejected_batch_never_touches_any_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("a");
    fs::write(&path, b"original")?;
    for answer in [Decision::Cancel, Decision::Reselect] {
        let selection = Target::select(vec![dir.path().join("b"), path.clone()], |_| Ok(answer))?;
        assert!(matches!(
            (selection, answer),
            (Selection::Cancel, Decision::Cancel) | (Selection::Reselect, Decision::Reselect)
        ));
    }
    assert_eq!(dir.path().read_dir()?.count(), 1);
    assert_eq!(fs::read(path)?, b"original");
    assert!(Target::select(vec![dir.path().to_owned()], |_| panic!()).is_err());
    Ok(())
}

#[test]
fn readonly_before_or_after_confirmation_preserves_original() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("material.mtlx");
    fs::write(&path, b"original")?;
    let target = approve(&path)?;
    let original = path.metadata()?.permissions();
    let mut ro = original.clone();
    ro.set_readonly(true);
    fs::set_permissions(&path, ro)?;
    assert!(Target::select(vec![path.clone()], |_| panic!()).is_err());
    assert!(store(&target).is_err());
    fs::set_permissions(&path, original)?;
    assert_eq!(fs::read(&path)?, b"original");
    store(&approve(&path)?)?;
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_deny_delete_keeps_original_until_lock_is_released() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("photo.exr");
    fs::write(&path, b"original")?;
    let target = approve(&path)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)?;
    let err = store(&target).unwrap_err();
    assert!(err.to_string().contains("发布"), "{err:#}");
    assert_eq!(fs::read(&path)?, b"original");
    drop(lock);
    assert_eq!(dir.path().read_dir()?.count(), 1);
    store(&approve(&path)?)?;
    assert_eq!(fs::read(&path)?, b"replacement");
    Ok(())
}

#[cfg(windows)]
#[test]
fn deny_delete_blocks_selection_before_confirmation_but_a_viewer_can_share() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原件.exr");
    fs::write(&path, b"original")?;
    // 能读、能写内容，但查看器禁止更名。不能引导用户确认再白跑一整次摄影。
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&path)?;
    let mut asked = false;
    let result = Target::select(vec![path.clone()], |_| {
        asked = true;
        Ok(Decision::Replace)
    });
    assert!(!asked, "禁止替换时仍发出了覆盖确认：{result:?}");
    let message = format!("{:#}", result.unwrap_err());
    assert!(
        message.contains("原件.exr") && message.contains("占用"),
        "{message}"
    );
    assert_eq!(fs::read(&path)?, b"original");
    drop(lock);

    // 查看器允许共享删除时可以选择，不必在点保存之前关掉查看器。
    // 预检不是落盘保证；部分系统仍要求实际替换前关闭读取者。
    let viewer = File::open(&path)?;
    let approved = approve(&path)?;
    drop(viewer);
    store(&approved)?;
    assert_eq!(fs::read(&path)?, b"replacement");
    Ok(())
}

#[test]
fn withdrawn_batch_stops_before_the_next_file_and_returns_no_partial_targets() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("一号.exr");
    fs::write(&path, b"original")?;
    // 第二个目标故意传目录，访问它就会返回非普通文件错误。
    let paths = vec![path.clone(), dir.path().to_owned()];
    let mut checks = 0;
    let selection = Candidates::inspect_while(paths, || {
        checks += 1;
        checks == 1
    })?;
    assert_eq!(checks, 2);
    assert!(selection.is_none());
    assert_eq!(fs::read(path)?, b"original");
    Ok(())
}
