#![cfg(windows)]
use cordis::{Context, PreparedPlugin};
use cordis_process_messages::{Messages, Receiver, Transport, run};
use std::{io, process::Command, sync::Mutex};

#[tokio::test]
async fn isolated_leases_and_unload() -> Result<(), cordis::BoxError> {
    let ctx = Context::new();
    let handle = ctx
        .spawn(PreparedPlugin::from_input(cordis_shm::SharedMemory, ()))
        .await?;
    let service = ctx.try_service::<Messages>()?;
    let mut a = Command::new("unused");
    let mut b = Command::new("unused");
    let mut first = service.0.attach(&mut a)?;
    let mut second = service.0.attach(&mut b)?;
    assert_ne!(a.get_envs().next().unwrap(), b.get_envs().next().unwrap());
    drop(service);
    handle.dispose().await?;
    assert!(ctx.try_service::<Messages>().is_err());
    assert_eq!(first.latest(), None);
    assert_eq!(second.latest(), None);
    Ok(())
}
// 不创建任何映射即可替换传输；即使子进程立即结束也必须读取末次快照。
struct Fake;
impl Transport for Fake {
    fn attach(&self, _: &mut Command) -> io::Result<Box<dyn Receiver>> {
        Ok(Box::new(Snapshot(Some(42))))
    }
}
struct Snapshot(Option<u32>);
impl Receiver for Snapshot {
    fn latest(&mut self) -> Option<u32> {
        self.0.take()
    }
}
#[test]
fn replace_transport_and_run_without_one() {
    let service = Messages(Box::new(Fake));
    let values = Mutex::new(Vec::new());
    for transport in [Some(&service), None] {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.arg("--list");
        assert!(
            run(&mut cmd, transport, &|v| values.lock().unwrap().push(v))
                .unwrap()
                .status
                .success()
        );
    }
    assert_eq!(values.into_inner().unwrap(), [42]);
}
