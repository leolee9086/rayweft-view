use super::*;
use cordis::PreparedPlugin;
use std::{sync::mpsc, time::Duration};
use tokio::{sync::oneshot, time::timeout};

const WAIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn mounted_service_keeps_lanes_separate_until_work_really_finishes()
-> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let handle = ctx
        .spawn(PreparedPlugin::from_input(FilePlugin, ()))
        .await?;
    let files = ctx.try_service::<Files>()?;
    let mut held = Vec::new();
    let here = std::thread::current().id();
    for lane in [Lane::Model, Lane::Read, Lane::Read, Lane::Read, Lane::Read] {
        let (tx, rx) = mpsc::channel();
        let (begun, started) = oneshot::channel();
        let (done, complete) = oneshot::channel();
        files.dispatch(
            lane,
            move || {
                begun.send(std::thread::current().id()).unwrap();
                Ok(rx.recv_timeout(WAIT)?)
            },
            move |r| done.send(r).unwrap(),
        )?;
        assert_ne!(here, timeout(WAIT, started).await??);
        held.push((tx, complete));
    }
    for lane in [Lane::Model, Lane::Read] {
        assert!(files.launch(lane, || Ok(())).is_err());
    }
    assert_eq!(files.run(Lane::Write, || Ok(42)).await?, 42);
    for (tx, complete) in held {
        tx.send(())?;
        timeout(WAIT, complete).await???;
    }
    files.run(Lane::Read, || Ok(())).await?;
    files.drain().await;
    handle.dispose().await?;
    assert!(ctx.try_service::<Files>().is_err());
    Ok(())
}

#[tokio::test]
async fn cancelled_caller_cannot_free_capacity_and_shutdown_waits_for_writes() -> Result<()> {
    let files = Arc::new(Files::new(Handle::current()));
    let (tx, rx) = mpsc::channel();
    let (start, ready) = oneshot::channel();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("取消请求后的成片");
    let output = path.clone();
    let owner = files.clone();
    let caller = tokio::spawn(async move {
        owner
            .run(Lane::ModelOutput, move || {
                start.send(()).unwrap();
                rx.recv_timeout(WAIT)?;
                std::fs::write(output, b"ready")?;
                Ok(())
            })
            .await
    });
    timeout(WAIT, ready).await??;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert!(files.launch(Lane::Model, || Ok(())).is_err());
    // 在执行器上先轮询一次排空；只有关停确实挂起后才放行工作线程。
    let drain = files.drain();
    tokio::pin!(drain);
    tokio::select! { biased; ()=&mut drain=>panic!("写入尚未完成"), ()=std::future::ready(())=>{} }
    assert!(!path.exists());
    tx.send(())?;
    timeout(WAIT, drain).await?;
    assert_eq!(std::fs::read(path)?, b"ready");
    for lane in [Lane::Read, Lane::Write, Lane::Model, Lane::ModelOutput] {
        assert!(files.launch(lane, || Ok(())).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn worker_failure_is_a_receipt_and_does_not_poison_retry() -> Result<()> {
    let files = Files::new(Handle::current());
    let (tx, rx) = oneshot::channel();
    files.dispatch(
        Lane::Model,
        || -> Result<()> { panic!("模拟模型解码器异常") },
        move |r| tx.send(r).unwrap(),
    )?;
    assert!(
        timeout(WAIT, rx)
            .await??
            .unwrap_err()
            .to_string()
            .contains("异常退出")
    );
    let error = files
        .run(Lane::Model, || -> Result<()> { anyhow::bail!("无权限") })
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "无权限");
    assert_eq!(files.run(Lane::Model, || Ok(1)).await?, 1);
    Ok(())
}

#[test]
fn panel_feedback_keeps_latest_ticket_and_scopes_independent() {
    let first = Slot::default();
    let second = Slot::default();
    first
        .submit(|id| {
            assert_eq!(id, 1);
            Ok(())
        })
        .unwrap();
    second.submit(|_| Ok(())).unwrap();
    first.submit(|_| Ok(())).unwrap();
    assert!(first.accepts(2, &Ok(())));
    assert!(!first.accepts(1, &Ok(())));
    assert!(first.accepts::<()>(1, &Err(anyhow::anyhow!("旧写入失败"))));
    assert!(second.accepts(1, &Ok(())));
}

#[tokio::test]
async fn refused_submission_keeps_real_receipt_and_retry_gets_next_ticket() -> Result<()> {
    let files = Files::new(Handle::current());
    let slot = Slot::default();
    let (release, gate) = mpsc::channel();
    let (done, result) = oneshot::channel();
    slot.submit(|ticket| {
        files.dispatch(
            Lane::Write,
            move || {
                gate.recv_timeout(WAIT)?;
                Ok(41)
            },
            move |outcome| done.send((ticket, outcome)).unwrap(),
        )
    })?;
    let full = files.writes.clone().try_acquire_owned()?;
    let refused = slot
        .submit(|_| files.dispatch(Lane::Write, || Ok(()), |_| panic!("未受理的任务不应有回执")));
    assert!(refused.is_err());
    release.send(())?;
    let (ticket, outcome) = timeout(WAIT, result).await??;
    assert!(slot.accepts(ticket, &outcome));
    assert_eq!(outcome?, 41);
    drop(full);
    slot.submit(|next| {
        assert_eq!(next, ticket + 1);
        Ok(())
    })?;
    assert!(!slot.accepts(ticket, &Ok(())));
    Ok(())
}

#[test]
fn first_capture_keeps_the_short_name_and_explicit_paths_stay_exact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("客厅.usdz");
    let pixel = image::Rgba([10, 20, 30, 255]);
    let path = save_capture(
        &source,
        image::RgbaImage::from_pixel(1, 1, pixel),
        std::time::UNIX_EPOCH,
    )?;
    assert_eq!(path, source.with_extension("rayweft.png"));
    assert!(save_png(&path, image::RgbaImage::new(1, 1)).is_err());
    assert_eq!(*image::open(&path)?.into_rgba8().get_pixel(0, 0), pixel);
    assert_eq!(dir.path().read_dir()?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn same_tick_captures_keep_both_images_and_report_their_own_paths() -> Result<()> {
    let files = Files::new(Handle::current());
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("客厅.北侧.usdz");
    let first = source.with_extension("rayweft.png");
    std::fs::write(&first, b"original")?;
    let instant = std::time::UNIX_EPOCH + Duration::from_millis(123);
    let colours = [[255, 0, 0, 255], [0, 0, 255, 255]];
    // 两个写槽共用同一毫秒，即使调度完全串行，第二份也一定遇到同名。
    let shoot = |colour| {
        let path = source.clone();
        files.run(Lane::Write, move || {
            let image = image::RgbaImage::from_pixel(2, 1, image::Rgba(colour));
            save_capture(&path, image, instant)
        })
    };
    let (red, blue) = tokio::join!(shoot(colours[0]), shoot(colours[1]));
    assert_eq!(std::fs::read(&first)?, b"original");
    let paths = [red?, blue?];
    assert_ne!(paths[0], paths[1]);
    assert!(paths.contains(&source.with_extension("rayweft-123.png")));
    for (path, colour) in paths.iter().zip(colours) {
        let saved = image::open(path)?.into_rgba8();
        assert_eq!(saved.dimensions(), (2, 1));
        assert!(saved.pixels().all(|p| p.0 == colour));
    }
    assert_eq!(dir.path().read_dir()?.count(), 3);
    Ok(())
}

#[tokio::test]
async fn export_new_respects_late_collisions_and_reports_only_published_files() -> Result<()> {
    use std::io::Write;
    let files = Files::new(Handle::current());
    let dir = tempfile::tempdir()?;
    let occupied = dir.path().join("原名.usda");
    let fresh = dir.path().join("换名.usda");
    let publish = |bytes: &[u8], target: &rayweft_output::Target| {
        target.publish(|out| Ok(out.write_all(bytes)?))?;
        Ok(target.path().to_owned())
    };
    // 模拟另一个程序在预检通过、场景仍在准备时抢先保存。
    let late = files
        .export_new(
            occupied.clone(),
            async {
                assert!(!occupied.try_exists()?);
                std::fs::write(&occupied, b"theirs")?;
                Ok(b"ours".as_slice())
            },
            publish,
        )
        .await
        .unwrap_err();
    assert_eq!(
        late.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(&occupied)?, b"theirs");
    assert_eq!(dir.path().read_dir()?.count(), 1);

    let retry = files
        .export_new(fresh.clone(), async { Ok(b"ours".as_slice()) }, publish)
        .await?;
    assert_eq!(retry, fresh);
    assert_eq!(std::fs::read(retry)?, b"ours");
    assert_eq!(std::fs::read(occupied)?, b"theirs");
    assert_eq!(dir.path().read_dir()?.count(), 2);
    Ok(())
}

#[tokio::test]
async fn export_new_can_be_cancelled_before_snapshot_without_holding_file_slots() -> Result<()> {
    let files = Arc::new(Files::new(Handle::current()));
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("取消.svg");
    let (started, ready) = oneshot::channel();
    let owner = files.clone();
    let reads = files.reads.available_permits();
    let caller = tokio::spawn(async move {
        owner
            .export_new(
                target,
                async {
                    started.send(()).unwrap();
                    std::future::pending::<Result<()>>().await
                },
                |(), _| -> Result<()> { panic!("未拿到场景，不应写入") },
            )
            .await
    });
    timeout(WAIT, ready).await??;
    assert_eq!(files.reads.available_permits(), reads);
    assert_eq!(files.writes.available_permits(), WRITE_LIMIT as usize);
    timeout(WAIT, files.drain()).await?;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert_eq!(dir.path().read_dir()?.count(), 0);
    Ok(())
}

#[test]
fn receipt_requires_ready_document_and_generation() {
    let origin = Origin {
        document: Some(3),
        generation: 4,
    };
    assert!(origin.current(origin, false));
    assert!(!origin.current(origin, true));
    assert!(!origin.current(
        Origin {
            document: Some(4),
            ..origin
        },
        false
    ));
    assert!(!origin.current(
        Origin {
            generation: 5,
            ..origin
        },
        false
    ));
    assert!(!origin.current(
        Origin {
            document: None,
            ..origin
        },
        false
    ));
}
