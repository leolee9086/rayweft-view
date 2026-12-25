//! 驱动与系统选择器相同的协议；测试从不创建原生窗口。
use super::*;
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    sync::{Arc, mpsc},
    time::Duration,
};

#[derive(Default)]
struct Script {
    paths: VecDeque<PathBuf>,
    answers: VecDeque<Decision>,
    seen: Vec<Vec<PathBuf>>,
}

impl Picker for Script {
    fn pick(&mut self) -> Result<Option<PathBuf>> {
        Ok(self.paths.pop_front())
    }
    fn confirm(&mut self, paths: &[&Path]) -> Result<Decision> {
        self.seen
            .push(paths.iter().map(|p| p.to_path_buf()).collect());
        self.answers.pop_front().context("多余的确认")
    }
}

#[test]
fn final_name_checked_once_and_no_reselects_without_touching_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().join("书柜");
    let chosen = dir.path().join("书柜二.USDZ");
    let path = base.with_extension("usdz");
    fs::write(&path, b"original")?;
    let request = Request::file("模型", "usdz", "书柜.usdz");
    let mut picker = Script {
        paths: [base.clone(), chosen.clone()].into(),
        answers: [Decision::Reselect].into(),
        ..Default::default()
    };
    let result = choose(&request, &mut picker, &|| true)?.unwrap();
    assert_eq!(picker.seen, [vec![path.clone()]]);
    assert_eq!(result[0].path(), chosen);
    result[0].publish(|file| Ok(file.write_all(b"new")?))?;
    assert_eq!(fs::read(&chosen)?, b"new");
    picker.paths.push_back(base.clone());
    picker.answers.push_back(Decision::Cancel);
    assert!(choose(&request, &mut picker, &|| true)?.is_none());
    assert!(choose(&request, &mut picker, &|| true)?.is_none());
    assert_eq!(fs::read(&path)?, b"original");
    picker.paths.push_back(base.with_extension("mtlx"));
    assert!(choose(&request, &mut picker, &|| true).is_err());
    assert_eq!(picker.seen.len(), 2);
    picker.paths.push_back(base);
    picker.answers.push_back(Decision::Replace);
    choose(&request, &mut picker, &|| true)?.unwrap()[0]
        .publish(|file| Ok(file.write_all(b"approved")?))?;
    assert_eq!(fs::read(path)?, b"approved");
    Ok(())
}

#[test]
fn batch_lists_only_conflicts_and_cannot_overwrite_late_arrivals() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let request = Request::Batch {
        settings: Settings::default(),
        count: 3,
    };
    let paths = request.paths(dir.path().into())?;
    for index in [0, 2] {
        fs::write(&paths[index], b"old")?;
    }
    let mut picker = Script {
        paths: [dir.path().to_owned()].into(),
        answers: [Decision::Replace].into(),
        ..Default::default()
    };
    let targets = choose(&request, &mut picker, &|| true)?.unwrap();
    assert_eq!(picker.seen, [vec![paths[0].clone(), paths[2].clone()]]);
    fs::write(&paths[1], b"external")?;
    for (i, target) in targets.iter().enumerate() {
        assert_eq!(target.path(), paths[i]);
        assert_eq!(
            target.publish(|f| Ok(f.write_all(b"render")?)).is_ok(),
            i != 1
        );
    }
    assert_eq!(fs::read(&paths[1])?, b"external");
    Ok(())
}

#[test]
fn picker_never_joins_event_thread_and_lease_lives_until_delivery() -> Result<()> {
    let dialogs = Dialogs::default();
    let (release, gate) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let (started, ready) = mpsc::channel();
    dialogs.reserve()?.start(
        move |_| {
            started.send(std::thread::current().id())?;
            Ok(gate.recv_timeout(WAIT)?)
        },
        7,
        move |r, session| tx.send((r, session)).unwrap(),
    )?;
    assert_ne!(ready.recv_timeout(WAIT)?, std::thread::current().id());
    assert!(dialogs.reserve::<()>().is_err());
    release.send(42)?;
    let (reply, session) = rx.recv_timeout(WAIT)?;
    assert_eq!(reply?, 42);
    assert!(dialogs.reserve::<()>().is_err());
    assert_eq!(session.take(), Some(7));
    assert_eq!(session.take(), None);
    let (tx, rx) = mpsc::channel();
    dialogs.reserve()?.start(
        |_| -> Result<()> { panic!("模拟壳层异常") },
        (),
        move |r, session| tx.send((r, session)).unwrap(),
    )?;
    let (reply, session) = rx.recv_timeout(WAIT)?;
    assert!(reply.is_err());
    drop(session);
    drop(dialogs.reserve::<()>()?);
    dialogs.close();
    assert!(dialogs.reserve::<()>().is_err());
    Ok(())
}

#[test]
fn revoke_queued_reply_releases_snapshot_and_cannot_consume_next_selection() -> Result<()> {
    let dialogs = Dialogs::default();
    let slots = Arc::new(tokio::sync::Semaphore::new(1));
    let (tx, rx) = mpsc::channel();
    dialogs.reserve()?.start(
        |_| Ok(PathBuf::from("旧图.png")),
        slots.clone().try_acquire_owned()?,
        move |r, session| tx.send((r, session)).unwrap(),
    )?;
    let (reply, old) = rx.recv_timeout(WAIT)?;
    assert_eq!(reply?, PathBuf::from("旧图.png"));
    assert_eq!(slots.available_permits(), 0);
    dialogs.revoke();
    assert_eq!(slots.available_permits(), 1);
    let (tx, rx) = mpsc::channel();
    dialogs.reserve()?.start(
        |_| Ok(()),
        "新模型",
        move |r, session| tx.send((r, session)).unwrap(),
    )?;
    let (reply, next) = rx.recv_timeout(WAIT)?;
    reply?;
    assert!(old.take().is_none());
    assert!(dialogs.reserve::<()>().is_err());
    assert_eq!(next.take(), Some("新模型"));
    Ok(())
}

#[test]
fn abandoned_and_revoked_reservations_do_not_start_a_worker() -> Result<()> {
    let dialogs = Dialogs::default();
    let before_snapshot = dialogs.reserve::<()>()?;
    let mut frozen = false;
    let declined = dialogs.reserve::<()>().map(|_| frozen = true);
    assert!(declined.is_err() && !frozen);
    drop(before_snapshot);
    let pending = dialogs.reserve()?;
    dialogs.revoke();
    assert!(pending.start(|_| Ok(()), (), |_, _| panic!()).is_err());
    drop(dialogs.reserve::<()>()?);
    Ok(())
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Stage {
    Pick,
    Confirm,
}

// 用消息精确停在系统调用内部，不靠睡眠猜测切换文档的时机。
struct PausedPicker {
    path: Option<PathBuf>,
    pause: Stage,
    answer: Decision,
    entered: Option<mpsc::Sender<()>>,
    release: mpsc::Receiver<()>,
    trace: Vec<Stage>,
}

const WAIT: Duration = Duration::from_secs(10);

impl PausedPicker {
    fn record(&mut self, stage: Stage) -> Result<()> {
        self.trace.push(stage);
        if self.pause == stage
            && let Some(entered) = self.entered.take()
        {
            entered.send(())?;
            self.release.recv_timeout(WAIT)?;
        }
        Ok(())
    }
}

impl Picker for PausedPicker {
    fn pick(&mut self) -> Result<Option<PathBuf>> {
        self.record(Stage::Pick)?;
        Ok(self.path.take())
    }

    fn confirm(&mut self, _: &[&Path]) -> Result<Decision> {
        self.record(Stage::Confirm)?;
        Ok(self.answer)
    }
}

fn interrupt_at(pause: Stage, answer: Decision, shutdown: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原件.usdz");
    fs::write(&path, b"original")?;
    let dialogs = Dialogs::default();
    let slots = Arc::new(tokio::sync::Semaphore::new(1));
    let snapshot = slots.clone().try_acquire_owned()?;
    let (entered, blocked) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let (send, replies) = mpsc::channel();
    let mut picker = PausedPicker {
        path: Some(path.clone()),
        pause,
        answer,
        entered: Some(entered),
        release,
        trace: vec![],
    };
    dialogs.reserve()?.start(
        move |live| {
            let reply = choose(
                &Request::file("模型", "usdz", "原件.usdz"),
                &mut picker,
                live,
            );
            done.send((picker.trace, matches!(reply, Ok(None))))?;
            reply
        },
        snapshot,
        move |_, _| send.send(()).unwrap(),
    )?;
    blocked.recv_timeout(WAIT)?;
    if shutdown {
        dialogs.close();
    } else {
        dialogs.revoke();
    }
    assert!(dialogs.reserve::<()>().is_err());
    let free = slots.available_permits();
    resume.send(())?;
    let (trace, cancelled) = finished.recv_timeout(WAIT)?;
    assert!(cancelled, "撤回后不应交出目标");
    let delivered = replies.recv_timeout(WAIT);
    let expected: &[Stage] = match pause {
        Stage::Pick => &[Stage::Pick],
        Stage::Confirm => &[Stage::Pick, Stage::Confirm],
    };
    assert_eq!(fs::read(&path)?, b"original");
    assert_eq!(
        trace, expected,
        "失效后不得再确认或重选；阻塞时可用配额={free}，回调={delivered:?}"
    );
    assert_eq!(free, 1);
    assert_eq!(delivered, Err(mpsc::RecvTimeoutError::Disconnected));
    Ok(())
}

#[test]
fn revoke_during_pick_stops_before_confirmation() -> Result<()> {
    interrupt_at(Stage::Pick, Decision::Reselect, false)
}

#[test]
fn revoke_during_confirmation_stops_before_reselection() -> Result<()> {
    interrupt_at(Stage::Confirm, Decision::Reselect, false)?;
    interrupt_at(Stage::Confirm, Decision::Reselect, true)
}

#[test]
fn revoke_during_confirmation_discards_positive_answer() -> Result<()> {
    interrupt_at(Stage::Confirm, Decision::Replace, false)
}

#[tokio::test]
async fn revoking_selection_after_dispatch_does_not_interrupt_approved_publish()
-> Result<(), cordis::BoxError> {
    use crate::files::{FilePlugin, Files, Lane};
    use cordis::{Context, PreparedPlugin};
    use tokio::{sync::oneshot, time::timeout};

    let ctx = Context::new();
    let handle = ctx
        .spawn(PreparedPlugin::from_input(FilePlugin, ()))
        .await?;
    let files = ctx.try_service::<Files>()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("确认后切换.usda");
    fs::write(&path, b"original")?;
    let mut picker = Script {
        paths: [path.clone()].into(),
        answers: [Decision::Replace].into(),
        ..Default::default()
    };
    let (post, event) = mpsc::channel();
    files.dialogs.reserve()?.start(
        move |live| {
            choose(
                &Request::file("模型", "usda", "场景.usda"),
                &mut picker,
                live,
            )
        },
        b"approved",
        move |result, session| post.send((result, session)).unwrap(),
    )?;
    let (reply, session) = event.recv_timeout(WAIT)?;
    let target = reply?.unwrap().pop().unwrap();
    let frozen = session.take().unwrap();
    let (started, ready) = oneshot::channel();
    let (release, gate) = mpsc::channel();
    let (done, receipt) = oneshot::channel();
    files.dispatch(
        Lane::Write,
        move || {
            target.publish(|tmp| {
                tmp.write_all(frozen)?;
                started.send(()).unwrap();
                gate.recv_timeout(WAIT)?;
                Ok(())
            })
        },
        move |result| done.send(result).unwrap(),
    )?;
    timeout(WAIT, ready).await??;
    files.dialogs.revoke();
    assert_eq!(fs::read(&path)?, b"original");
    release.send(())?;
    timeout(WAIT, receipt).await???;
    assert_eq!(fs::read(path)?, b"approved");
    files.drain().await;
    handle.dispose().await?;
    Ok(())
}
