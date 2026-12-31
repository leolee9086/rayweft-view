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
    indices: VecDeque<usize>,
    paths: VecDeque<PathBuf>,
    answers: VecDeque<Decision>,
    seen: Vec<Vec<PathBuf>>,
    errors: Vec<String>,
    recoveries: VecDeque<Recovery>,
}

impl Picker for Script {
    fn type_index(&mut self) -> Result<usize> {
        self.indices.pop_front().context("多余的格式选择")
    }
    fn pick(&mut self) -> Result<Option<PathBuf>> {
        Ok(self.paths.pop_front())
    }
    fn confirm(&mut self, paths: &[&Path]) -> Result<Decision> {
        self.seen
            .push(paths.iter().map(|p| p.to_path_buf()).collect());
        self.answers.pop_front().context("多余的确认")
    }

    fn unavailable(&mut self, error: &anyhow::Error) -> Result<Recovery> {
        self.errors.push(format!("{error:#}"));
        self.recoveries.pop_front().context("多余的重选提示")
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
    let paths = request.paths(dir.path().into(), 0)?;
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
    Unavailable,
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

    fn unavailable(&mut self, _: &anyhow::Error) -> Result<Recovery> {
        self.record(Stage::Unavailable)?;
        Ok(Recovery::Reselect)
    }
}

fn interrupt_at(pause: Stage, answer: Decision, shutdown: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原件.usdz");
    fs::write(&path, b"original")?;
    // 停在无法替换提示里，要求文档撤回后即使选了“重试”也不能再弹框。
    let _lock = if pause == Stage::Unavailable {
        Some(deny_replace(&path)?)
    } else {
        None
    };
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
        Stage::Unavailable => &[Stage::Pick, Stage::Unavailable],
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

fn deny_replace(path: &Path) -> Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    Ok(fs::OpenOptions::new().read(true).share_mode(1).open(path)?)
}

#[test]
fn unavailable_revoke_cannot_open_another_picker() -> Result<()> {
    interrupt_at(Stage::Unavailable, Decision::Reselect, false)?;
    interrupt_at(Stage::Unavailable, Decision::Reselect, true)
}

#[test]
fn unavailable_batch_can_cancel_or_reselect_without_carrying_over_approval() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let request = Request::Batch {
        settings: Settings::default(),
        count: 3,
    };
    let paths = request.paths(first.path().into(), 0)?;
    let next = request.paths(second.path().into(), 0)?;
    // 第一张可以替换，第三张被锁住：必须整批重选，不能先确认第一张。
    for path in [&paths[0], &paths[2], &next[1]] {
        fs::write(path, b"old")?;
    }
    let _lock = deny_replace(&paths[2])?;
    let mut picker = Script {
        paths: [
            first.path().into(),
            first.path().into(),
            second.path().into(),
        ]
        .into(),
        recoveries: [Recovery::Cancel, Recovery::Reselect].into(),
        answers: [Decision::Replace].into(),
        ..Default::default()
    };
    assert!(choose(&request, &mut picker, &|| true)?.is_none());
    assert!(picker.seen.is_empty());
    let targets = choose(&request, &mut picker, &|| true)?.unwrap();
    assert_eq!(picker.errors.len(), 2);
    assert!(picker.errors[0].contains(&paths[2].display().to_string()));
    assert_eq!(picker.seen, [vec![next[1].clone()]]);
    assert_eq!(targets.len(), next.len());
    for (target, name) in targets.iter().zip(next) {
        assert_eq!(target.path(), name);
        target.publish(|tmp| Ok(tmp.write_all(b"new")?))?;
        assert_eq!(fs::read(name)?, b"new");
    }
    assert_eq!(fs::read(&paths[0])?, b"old");
    assert!(!paths[1].exists());
    assert_eq!(fs::read(&paths[2])?, b"old");
    Ok(())
}

#[tokio::test]
async fn unavailable_reselection_keeps_frozen_section_until_real_receipt()
-> Result<(), cordis::BoxError> {
    use crate::files::{FilePlugin, Files, Lane};
    use cordis::{Context, PreparedPlugin};
    use rayweft_view::{archive::Usd, clipping::slice::Face, import::ModelFormat};

    let ctx = Context::new();
    let handle = ctx
        .spawn(PreparedPlugin::from_input(FilePlugin, ()))
        .await?;
    let files = ctx.try_service::<Files>()?;
    let mut doc = Usd.open(Path::new("examples/section-demo.usda"))?;
    let face = Face {
        volume: 0,
        axis: 2,
        upper: true,
    };
    doc.paint_section_face(None, face, doc.material_slot(0)?, |_, _| Ok(()))?;
    let frozen = doc.export_snapshot(None)?;
    drop(doc);

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("原件.usdz");
    let other = dir.path().join("另存.usdz");
    fs::write(&path, b"original")?;
    fs::write(&other, b"other")?;
    let _lock = deny_replace(&path)?;
    let mut picker = Script {
        paths: [path.clone(), other.clone()].into(),
        recoveries: [Recovery::Reselect].into(),
        answers: [Decision::Replace].into(),
        ..Default::default()
    };
    let (post, event) = mpsc::channel();
    files.dialogs.reserve()?.start(
        move |live| {
            let request = Request::file("模型", "usdz", "原件.usdz");
            let reply = choose(&request, &mut picker, live)?;
            Ok((reply, picker))
        },
        frozen,
        move |result, session| post.send((result, session)).unwrap(),
    )?;
    let (result, session) = event.recv_timeout(WAIT)?;
    let (choice, picker) = result?;
    assert_eq!(picker.seen, [vec![other.clone()]]);
    assert_eq!(picker.errors.len(), 1);
    let target = choice.unwrap().pop().unwrap();
    let export = session.take().unwrap();
    drop(files.dialogs.reserve::<()>()?);
    assert_eq!(fs::read(&other)?, b"other");
    files
        .run(Lane::Write, move || export.publish(&target))
        .await?;
    let mut restored = Usd.open(&other)?;
    let scope = restored.shot_visibility(None)?.unwrap();
    let caps = scope.caps(&restored.world)?;
    assert_eq!(caps.0.len(), 3);
    assert_eq!(fs::read(&path)?, b"original");
    files.drain().await;
    handle.dispose().await?;
    Ok(())
}

#[test]
fn model_save_always_defaults_to_usdz_and_rechecks_the_chosen_type() -> Result<()> {
    use crate::asset_save::Format;
    for source in [
        "灯.第一版.UsDz",
        "灯.第一版.usda",
        "灯.第一版.USD",
        "灯.第一版.usdc",
        "灯.第一版.glb",
    ] {
        for suffix in ["导出", "选区"] {
            let request = Format::model_request(Path::new(source), suffix);
            let Request::File { types, name } = &request else {
                panic!()
            };
            assert_eq!(types[0].1, "usdz");
            assert_eq!(*name, format!("灯.第一版-{suffix}.usdz"));
            assert_eq!(types.len(), 4);
            for (index, &(_, selected)) in types.iter().enumerate() {
                let chosen = PathBuf::from("交付").with_extension(selected);
                assert_eq!(request.paths("交付".into(), index)?, [chosen]);
            }
            assert!(request.paths("不要改写.mtlx".into(), 0).is_err());
            assert!(request.paths("未知".into(), 4).is_err());
        }
    }
    Ok(())
}

#[test]
fn material_save_defaults_to_single_file_usdz_and_keeps_mtlx_explicit() -> Result<()> {
    use crate::asset_save::Format;
    let request = Format::Material.request(Path::new("客厅.usdc"), "材质2");
    let Request::File { types, name } = &request else {
        panic!()
    };
    assert_eq!(types.len(), 2);
    assert_eq!(types[0].1, "usdz");
    assert_eq!(types[1].1, "mtlx");
    assert_eq!(*name, "客厅-材质2.usdz");
    assert_eq!(
        request.paths("交付".into(), 0)?,
        [PathBuf::from("交付.usdz")]
    );
    assert_eq!(
        request.paths("交付".into(), 1)?,
        [PathBuf::from("交付.mtlx")]
    );
    assert!(request.paths("交付".into(), 2).is_err());
    let explicit = Format::Mtlx.request(Path::new("客厅.usdc"), "材质2");
    let Request::File { types, name } = &explicit else {
        panic!()
    };
    assert_eq!(types.len(), 1);
    assert_eq!(types[0], ("MaterialX  ·  OpenPBR 文本", "mtlx"));
    assert_eq!(*name, "客厅-材质2.mtlx");
    Ok(())
}

#[test]
fn changed_model_type_prompts_only_for_the_final_destination() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().join("保留同名");
    let original = base.with_extension("usdz");
    let other = base.with_extension("usda");
    fs::write(&original, b"keep bundle")?;
    fs::write(&other, b"keep text")?;
    let request = crate::asset_save::Format::model_request(&original, "导出");
    let Request::File { types, .. } = &request else {
        panic!()
    };
    let mut picker = Script {
        paths: [base.clone(), base].into(),
        answers: [Decision::Reselect, Decision::Cancel].into(),
        indices: [0, types.iter().position(|t| t.1 == "usda").unwrap()].into(),
        ..Default::default()
    };
    assert!(choose(&request, &mut picker, &|| true)?.is_none());
    assert_eq!(picker.seen, [vec![original.clone()], vec![other.clone()]]);
    assert_eq!(fs::read(original)?, b"keep bundle");
    assert_eq!(fs::read(other)?, b"keep text");
    Ok(())
}

#[test]
fn input_owns_extension_names_for_the_system_filter() -> Result<()> {
    // 导入器只借出扩展名；选择器持有自己的副本，直到系统对话框结束。
    let importer = rayweft_view::import::Importers::default();
    let material = Input {
        label: "材质文件",
        extensions: importer.material_extensions(),
    };
    assert!(material.spec().contains("*.usdz"));
    assert!(material.spec().contains("*.mtlx"));
    let borrowed = Input {
        label: "模型或全景",
        extensions: ["hdr", "exr"].into_iter().map(str::to_owned).collect(),
    };
    assert_eq!(borrowed.spec(), "*.hdr;*.exr");
    Ok(())
}
