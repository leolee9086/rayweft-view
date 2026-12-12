//! 子进程状态快照。允许合并，不保证逐条投递。
use std::{
    io,
    process::{Command, Output},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
pub struct Messages(pub Box<dyn Transport>);
impl cordis::Service for Messages {
    const NAME: &'static str = "cordis/process/latest-v1";
}
pub trait Transport: Send + Sync {
    /// 每次调用独占通道，失败时不修改命令。
    fn attach(&self, cmd: &mut Command) -> io::Result<Box<dyn Receiver>>;
}
pub trait Receiver: Send {
    fn latest(&mut self) -> Option<u32>;
}

/// 标准输出和错误仍由标准库并发排空；状态监听仅活到本次调用结束。
pub fn run(
    cmd: &mut Command,
    service: Option<&Messages>,
    notify: &(dyn Fn(u32) + Sync),
) -> io::Result<Output> {
    let Some(service) = service else {
        return cmd.output();
    };
    let mut rx = match service.0.attach(cmd) {
        Ok(rx) => rx,
        Err(e) => {
            eprintln!("状态通道不可用：{e}");
            return cmd.output();
        }
    };
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let done = &done;
        let worker = thread::Builder::new()
            .name("process-state".into())
            .spawn_scoped(scope, move || {
                while !done.load(Ordering::Acquire) {
                    if let Some(value) = rx.latest() {
                        notify(value)
                    }
                    thread::park_timeout(Duration::from_millis(40));
                }
                if let Some(value) = rx.latest() {
                    notify(value)
                }
            })?;
        let result = cmd.output();
        done.store(true, Ordering::Release);
        worker.thread().unpark();
        result
    })
}
