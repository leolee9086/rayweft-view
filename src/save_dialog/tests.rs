//! 驱动与系统选择器相同的协议；测试从不创建原生窗口。
use super::*;
use std::{collections::VecDeque, fs, io::Write, sync::mpsc, time::Duration};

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
    let result = choose(&request, &mut picker)?.unwrap();
    assert_eq!(picker.seen, [vec![path.clone()]]);
    assert_eq!(result[0].path(), chosen);
    result[0].publish(|file| Ok(file.write_all(b"new")?))?;
    assert_eq!(fs::read(&chosen)?, b"new");
    picker.paths.push_back(base.clone());
    picker.answers.push_back(Decision::Cancel);
    assert!(choose(&request, &mut picker)?.is_none());
    assert!(choose(&request, &mut picker)?.is_none());
    assert_eq!(fs::read(&path)?, b"original");
    picker.paths.push_back(base.with_extension("mtlx"));
    assert!(choose(&request, &mut picker).is_err());
    assert_eq!(picker.seen.len(), 2);
    picker.paths.push_back(base);
    picker.answers.push_back(Decision::Replace);
    choose(&request, &mut picker)?.unwrap()[0].publish(|file| Ok(file.write_all(b"approved")?))?;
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
    let targets = choose(&request, &mut picker)?.unwrap();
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
    let wait = Duration::from_secs(10);
    let dialogs = Dialogs::default();
    let (release, gate) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let (started, ready) = mpsc::channel();
    dialogs.start(
        move || {
            started.send(std::thread::current().id())?;
            Ok(gate.recv_timeout(wait)?)
        },
        move |r, lease| tx.send((r, lease)).unwrap(),
    )?;
    assert_ne!(ready.recv_timeout(wait)?, std::thread::current().id());
    assert!(dialogs.start(|| Ok(()), |_, _| panic!()).is_err());
    release.send(42)?;
    let (reply, lease) = rx.recv_timeout(wait)?;
    assert_eq!(reply?, 42);
    assert!(dialogs.start(|| Ok(()), |_, _| panic!()).is_err());
    drop(lease);
    let (tx, rx) = mpsc::channel();
    dialogs.start(
        || -> Result<()> { panic!("模拟壳层异常") },
        move |r, lease| tx.send((r, lease)).unwrap(),
    )?;
    let (reply, lease) = rx.recv_timeout(wait)?;
    assert!(reply.is_err());
    drop(lease);
    dialogs.close();
    assert!(dialogs.start(|| Ok(()), |_, _| panic!()).is_err());
    Ok(())
}
