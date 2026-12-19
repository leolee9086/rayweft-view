use super::*;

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
