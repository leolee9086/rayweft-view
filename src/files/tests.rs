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
