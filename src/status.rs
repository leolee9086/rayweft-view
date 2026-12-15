//! Cordis 状态服务。工作线程持有任务凭证，结束时只撤下自己的记录。
use cordis::{Context, Plugin, Service, service::ServicePublishError};
use std::{
    collections::BTreeMap,
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Instant,
};
#[derive(Default)]
pub struct Status(Mutex<State>);
#[derive(Default)]
struct State {
    next: u64,
    tasks: BTreeMap<u64, Row>,
}
#[derive(Clone)]
pub struct Row {
    pub label: &'static str,
    pub count: Option<(usize, usize)>,
    pub start: Instant,
    pub failed: bool,
}
pub struct Task(Arc<Status>, u64);
impl Status {
    pub fn begin(self: &Arc<Self>, label: &'static str) -> Task {
        let mut state = self.0.lock().unwrap();
        state.next += 1;
        let id = state.next;
        state.tasks.insert(
            id,
            Row {
                label,
                count: None,
                start: Instant::now(),
                failed: false,
            },
        );
        Task(self.clone(), id)
    }
    pub fn snapshot(&self) -> Vec<Row> {
        self.0.lock().unwrap().tasks.values().cloned().collect()
    }
    pub fn busy(&self) -> bool {
        self.0.lock().unwrap().tasks.values().any(|r| !r.failed)
    }
}
impl Task {
    pub fn stage(&self, label: &'static str) {
        if let Some(row) = self.0.0.lock().unwrap().tasks.get_mut(&self.1) {
            row.label = label;
            row.start = Instant::now();
            row.count = None;
        }
    }
    pub fn count(&self, done: usize, total: usize) {
        if let Some(row) = self.0.0.lock().unwrap().tasks.get_mut(&self.1) {
            row.count = Some((done, total));
        }
    }
}
impl Drop for Task {
    fn drop(&mut self) {
        let mut state = self.0.0.lock().unwrap();
        if std::thread::panicking() {
            if let Some(row) = state.tasks.get_mut(&self.1) {
                row.failed = true;
            }
        } else {
            state.tasks.remove(&self.1);
        }
    }
}
impl Service for Status {
    const NAME: &'static str = "rayweft/view/status";
}
pub struct StatusPlugin;
impl Plugin for StatusPlugin {
    type Config = ();
    type Input = ();
    type PrepareError = Infallible;
    type ApplyError = ServicePublishError;
    fn prepare(&self, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
    async fn apply(&self, ctx: Context, _: &()) -> Result<(), ServicePublishError> {
        let _publication = ctx.provide(Arc::new(Status::default()))?;
        Ok(())
    }
}
#[test]
fn overlapping_tasks_finish_independently() {
    let status = Arc::new(Status::default());
    let first = status.begin("管线");
    let second = status.begin("天球");
    drop(first);
    assert_eq!(status.snapshot()[0].label, "天球");
    drop(second);
    assert!(!status.busy());
}
