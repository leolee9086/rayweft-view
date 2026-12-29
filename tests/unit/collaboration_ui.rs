use super::*;

fn approval(session: u64) -> Approval {
    Approval {
        session,
        request: "delete-1".into(),
        description: "灯具".into(),
    }
}

#[test]
fn reconnect_cannot_reuse_a_previous_delete_click() {
    let mut controls = Controls::default();
    let status = Status {
        enabled: true,
        attached: true,
        ..Default::default()
    };
    assert!(controls.update(status.clone(), Some(approval(1))));
    controls.intent = Some(Intent::Decide {
        session: 1,
        request: "delete-1".into(),
        approved: true,
    });
    assert!(!controls.update(status.clone(), Some(approval(1))));
    assert!(controls.intent.is_some());
    assert!(controls.update(status, Some(approval(2))));
    assert!(controls.modal());
    assert!(controls.intent.is_none());
    assert!(controls.update(Status::default(), None));
    assert!(!controls.modal());
    assert!(
        !controls.update(Status::default(), None),
        "静止帧不得持续重绘"
    );
}
