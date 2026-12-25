//! 系统调用未返回时仍只允许一套窗口。文档快照可以先撤回，不必等待系统。
//! 每次预留独立分配状态；文件服务只保留弱引用，丢弃事件或启动失败也能自动释放。
use anyhow::{Context, Result, ensure};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

trait Revoke: Send + Sync {
    fn revoke(&self);
}

pub(crate) struct Dialogs {
    slot: Arc<Semaphore>,
    current: Mutex<Option<Weak<dyn Revoke>>>,
}

impl Default for Dialogs {
    fn default() -> Self {
        Self {
            slot: Arc::new(Semaphore::new(1)),
            current: Mutex::default(),
        }
    }
}

impl Dialogs {
    pub(crate) fn reserve<F: Send + 'static>(&self) -> Result<Reservation<F>> {
        let mut current = self.current.lock().unwrap();
        let permit = self
            .slot
            .clone()
            .try_acquire_owned()
            .context("请先关闭上一个文件选择框或覆盖提示，再重试")?;
        let session = Arc::new(Session(Mutex::new(State::Reserved)));
        *current = Some(Arc::downgrade(&(session.clone() as Arc<dyn Revoke>)));
        Ok(Reservation { session, permit })
    }

    pub(crate) fn revoke(&self) {
        let current = self.current.lock().unwrap().take();
        if let Some(session) = current.and_then(|weak| weak.upgrade()) {
            session.revoke();
        }
    }

    pub(crate) fn close(&self) {
        self.slot.close();
        self.revoke();
    }
}

enum State<F> {
    Reserved,
    Showing(F),
    Queued(F, OwnedSemaphorePermit),
    Finished,
}

pub(super) struct Session<F>(Mutex<State<F>>);

impl<F> Session<F> {
    // 临界区只移交所有权。销毁快照、系统调用和事件投递都在锁外。
    fn finish(&self) -> State<F> {
        std::mem::replace(&mut *self.0.lock().unwrap(), State::Finished)
    }

    pub(super) fn take(&self) -> Option<F> {
        match self.finish() {
            State::Queued(receive, permit) => {
                drop(permit);
                Some(receive)
            }
            _ => None,
        }
    }
}

impl<F: Send> Revoke for Session<F> {
    fn revoke(&self) {
        drop(self.finish());
    }
}

pub(crate) struct Reservation<F> {
    session: Arc<Session<F>>,
    permit: OwnedSemaphorePermit,
}

impl<F: Send + 'static> Reservation<F> {
    pub(super) fn start<T: Send + 'static>(
        self,
        pick: impl FnOnce(&dyn Fn() -> bool) -> Result<T> + Send + 'static,
        receive: F,
        post: impl FnOnce(Result<T>, Arc<Session<F>>) + Send + 'static,
    ) -> Result<()> {
        let Self { session, permit } = self;
        {
            let mut state = session.0.lock().unwrap();
            ensure!(matches!(*state, State::Reserved), "文件选择已撤回");
            *state = State::Showing(receive);
        }
        std::thread::Builder::new()
            .name("file-dialog-sta".into())
            .spawn(move || {
                let live = || matches!(*session.0.lock().unwrap(), State::Showing(_));
                if !live() {
                    return;
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pick(&live)))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("文件对话框异常退出")));
                {
                    let mut state = session.0.lock().unwrap();
                    let State::Showing(receive) = std::mem::replace(&mut *state, State::Finished)
                    else {
                        return;
                    };
                    // 系统已返回，排队中的文档回调可以和选择许可一起撤回。
                    *state = State::Queued(receive, permit);
                }
                post(result, session);
            })
            .context("无法启动文件对话框")?;
        Ok(())
    }
}
