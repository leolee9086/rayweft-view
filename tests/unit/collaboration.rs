//! 协作会话、版本与冲突控制的逻辑测试。不构造 App，只驱动纯状态机与真实世界事务。
use super::*;
use bevy_ecs::entity::Entity;
use bevy_ecs::world::World;
use glam::Mat4;
use rayweft_view::scene::Node;
use rayweft_view::transforms::Transforms;
use serde_json::json;
use tokio::sync::oneshot;

fn versions() -> Versions {
    Versions {
        instance: 11,
        document: 7,
        generation: 3,
        tree: 1,
        selection: 2,
        commit: 4,
        display: 5,
    }
}

fn snapshot(world: WorldId) -> Snapshot {
    Snapshot {
        loading: false,
        document: Some(7),
        view: true,
        shot: false,
        tree_busy: false,
        modal: false,
        idle: true,
        world: Some(world),
        versions: Some(versions()),
    }
}

/// 两个根节点，其中 A 带一个子项。
fn world_with_tree() -> (World, Entity, Entity, Entity) {
    let mut w = World::new();
    let node = |index: usize, parent: Option<Entity>| Node {
        source_index: index,
        parent,
        local: Mat4::IDENTITY,
        global: Mat4::IDENTITY,
    };
    let a = w.spawn(node(0, None)).id();
    let b = w.spawn(node(1, None)).id();
    let c = w.spawn(node(2, Some(a))).id();
    (w, a, b, c)
}

fn pending(
    session: &Session,
    request: &str,
    world: WorldId,
    plan: Deletion,
) -> (Pending, oneshot::Receiver<Receipt>) {
    let (tx, rx) = oneshot::channel();
    let info = PendingInfo {
        request: request.to_owned(),
        description: "删除 2 个分支，共 3 个节点。".to_owned(),
        session: session.current_session(),
        document: 7,
        generation: 3,
        tree: 1,
        selection: 2,
        world,
        branches: plan.roots().len(),
        nodes: plan.affected().len(),
        hidden: 0,
        before: versions(),
    };
    let pending = Pending::new(info, format!("delete|{request}"), plan, tx);
    (pending, rx)
}

fn received(rx: &mut oneshot::Receiver<Receipt>) -> Receipt {
    match rx.try_recv() {
        Ok(receipt) => receipt,
        Err(err) => panic!("回执未送达: {err:?}"),
    }
}

#[test]
fn expect_mismatch_names_the_changed_version() {
    let now = versions();
    let expect = now.expect();
    assert_eq!(expect_mismatch(&now, &expect), None);
    // 另一个窗口即使文档与版本相同，也不能用本窗口的预检版本。
    let other_window = Versions {
        instance: 12,
        ..now
    };
    assert!(
        expect_mismatch(&other_window, &expect)
            .unwrap()
            .contains("窗口")
    );
    let moved = Versions { document: 8, ..now };
    assert!(expect_mismatch(&moved, &expect).unwrap().contains("文档"));
    let reloaded = Versions {
        generation: 4,
        ..now
    };
    assert!(
        expect_mismatch(&reloaded, &expect)
            .unwrap()
            .contains("世代")
    );
    let restructured = Versions { tree: 2, ..now };
    assert!(
        expect_mismatch(&restructured, &expect)
            .unwrap()
            .contains("层级")
    );
    let edited = Versions { commit: 5, ..now };
    assert!(
        expect_mismatch(&edited, &expect)
            .unwrap()
            .contains("commit")
    );
    // 选区与显示状态变化不算预检过期：只有依赖它们的操作才单独校验。
    let unrelated = Versions {
        selection: 99,
        display: 99,
        ..now
    };
    assert_eq!(expect_mismatch(&unrelated, &expect), None);
    // 调用方明确声明依赖人的当前选区时，改选才让预检过期。
    let bound = Expect {
        selection: Some(now.selection),
        ..expect
    };
    assert_eq!(expect_mismatch(&now, &bound), None);
    assert!(
        expect_mismatch(&unrelated, &bound)
            .unwrap()
            .contains("选区")
    );
}

#[test]
fn committed_advances_commit_version() {
    let mut w = World::new();
    assert_eq!(commit_count(&w), 0);
    committed(&mut w);
    committed(&mut w);
    assert_eq!(commit_count(&w), 2);
}

#[test]
fn receipt_json_reports_source_and_versions() {
    let receipt = Receipt::committed(
        "r1",
        versions(),
        Some(Versions {
            commit: 5,
            ..versions()
        }),
        vec!["7".to_owned()],
        json!({"updated": 1}),
    );
    let value = receipt.json();
    assert_eq!(value["request"], "r1");
    assert_eq!(value["source"], "automation");
    assert_eq!(value["status"], "committed");
    assert_eq!(value["before"]["commit"], 4);
    assert_eq!(value["after"]["commit"], 5);
    assert_eq!(value["targets"][0], "7");
    assert_eq!(value["result"]["updated"], 1);
    assert!(value.get("detail").is_none());
    assert!(value.get("duplicate").is_none());
    let duplicate = receipt.as_duplicate().json();
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["result"]["updated"], 1);
    let conflict = Receipt::conflict("r2", "层级已变化", Some(versions()), None).json();
    assert_eq!(conflict["status"], "conflict");
    assert_eq!(conflict["detail"], "层级已变化");
    assert!(conflict.get("result").is_none());
    assert_eq!(Receipt::busy("r3", "正在拖动").json()["status"], "busy");
}

#[test]
fn gate_checks_duplicate_connection_busy_and_versions() {
    let session = Session::new();
    let conn = session.connection_opened();
    let (w, _a, _b, _c) = world_with_tree();
    let snap = snapshot(w.id());
    let expect = versions().expect();
    // 正常放行，返回提交前版本。
    assert_eq!(
        gate(&session, &snap, conn, "r1", "fp1", &expect),
        Ok(versions())
    );
    // 版本过期。
    let mut stale = snap.clone();
    stale.versions = Some(Versions {
        tree: 9,
        ..versions()
    });
    let conflict = gate(&session, &stale, conn, "r1", "fp1", &expect).unwrap_err();
    assert_eq!(conflict["status"], "conflict");
    assert_eq!(conflict["source"], "automation");
    // 人正在编辑树或弹窗：忙碌，不打断手势。
    let mut busy = snap.clone();
    busy.tree_busy = true;
    let busy = gate(&session, &busy, conn, "r1", "fp1", &expect).unwrap_err();
    assert_eq!(busy["status"], "busy");
    // 没有连接或连接代数不符：拒绝提交。
    let gone = gate(&session, &snap, NO_CONNECTION, "r1", "fp1", &expect).unwrap_err();
    assert_eq!(gone["status"], "cancelled");
    session.connection_closed(conn);
    let stale_connection = gate(&session, &snap, conn, "r1", "fp1", &expect).unwrap_err();
    assert_eq!(stale_connection["status"], "cancelled");
    let conn = session.connection_opened();
    // 同号同参重试返回原回执，不重复执行。
    let receipt = Receipt::committed(
        "r1",
        versions(),
        Some(Versions {
            commit: 5,
            ..versions()
        }),
        vec!["1".to_owned()],
        json!({"updated": 1}),
    );
    session.remember("fp1", receipt);
    let duplicate = gate(&session, &snap, conn, "r1", "fp1", &expect).unwrap_err();
    assert_eq!(duplicate["status"], "committed");
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["result"]["updated"], 1);
    // 同号异参不得复用原回执。
    let reused = gate(&session, &snap, conn, "r1", "fp2", &expect).unwrap_err();
    assert_eq!(reused["status"], "rejected");
}

#[test]
fn gate_is_blocked_while_another_delete_waits() {
    let session = Session::new();
    let conn = session.connection_opened();
    let (mut w, a, b, _c) = world_with_tree();
    let world = w.id();
    let snap = snapshot(world);
    let expect = versions().expect();
    let plan = Transforms
        .prepare_deletion(&mut w, &[a, b])
        .expect("准备删除");
    let (waiting, _rx) = pending(&session, "del-1", world, plan);
    session.enqueue_delete(waiting).expect("登记待确认");
    let blocked = gate(&session, &snap, conn, "r2", "fp2", &expect).unwrap_err();
    assert_eq!(blocked["status"], "busy");
    // 同一请求号重试得到 pending 回执，不新开确认。
    let again = gate(&session, &snap, conn, "del-1", "delete|del-1", &expect).unwrap_err();
    assert_eq!(again["status"], "pending");
    assert_eq!(again["duplicate"], true);
    let reused = gate(&session, &snap, conn, "del-1", "other", &expect).unwrap_err();
    assert_eq!(reused["status"], "rejected");
}

#[test]
fn delete_pending_is_voided_by_disconnect_and_reconnect() {
    let session = Session::new();
    let conn = session.connection_opened();
    assert_eq!(conn, 1);
    assert_eq!(session.current_session(), 1);
    let (mut w, a, b, _c) = world_with_tree();
    let world = w.id();
    let plan = Transforms
        .prepare_deletion(&mut w, &[a, b])
        .expect("准备删除");
    assert_eq!(plan.roots().len(), 2);
    assert_eq!(plan.affected().len(), 3);
    let (first, mut rx) = pending(&session, "del-1", world, plan);
    session.enqueue_delete(first).expect("登记待确认");
    let info = session.pending().expect("待确认摘要");
    assert_eq!(info.request, "del-1");
    assert_eq!(info.session, conn);
    assert_eq!(info.branches, 2);
    assert_eq!(info.nodes, 3);
    // 另一删除被挡住。
    let plan = Transforms
        .prepare_deletion(&mut w, &[a, b])
        .expect("准备删除");
    let (second, _rx2) = pending(&session, "del-2", world, plan);
    let blocked = session.enqueue_delete(second).expect_err("应有忙碌回执");
    assert_eq!(blocked.status, "busy");
    // 断连立即作废并通知等待者。
    session.connection_closed(conn);
    assert!(session.pending().is_none());
    assert_eq!(session.current_session(), NO_CONNECTION);
    let receipt = received(&mut rx);
    assert_eq!(receipt.status, "cancelled");
    assert_eq!(receipt.request, "del-1");
    // 重连得到新代数，旧 pending 不会复活。
    let next = session.connection_opened();
    assert_eq!(next, 2);
    assert!(session.pending().is_none());
    // 同号重试取回已存的 cancelled 回执，而不是重新排队。
    let (fingerprint, stored) = session.lookup("del-1").expect("已留存回执");
    assert_eq!(fingerprint, "delete|del-1");
    assert_eq!(stored.status, "cancelled");
    // 同一请求号再次登记同一删除，得到 pending 回执而非第二份等待。
    let plan = Transforms
        .prepare_deletion(&mut w, &[a, b])
        .expect("准备删除");
    let (third, _rx3) = pending(&session, "del-3", world, plan);
    session.enqueue_delete(third).expect("新连接可登记");
    let plan = Transforms
        .prepare_deletion(&mut w, &[a, b])
        .expect("准备删除");
    let (same, _rx4) = pending(&session, "del-3", world, plan);
    let duplicate = session
        .enqueue_delete(same)
        .expect_err("应返回 pending 回执");
    assert_eq!(duplicate.status, "pending");
    assert!(duplicate.duplicate);
    session.disconnect_all();
    assert!(session.pending().is_none());
    assert_eq!(session.current_session(), NO_CONNECTION);
}

#[test]
fn cancel_resolves_pending_and_keeps_receipt() {
    let session = Session::new();
    let _conn = session.connection_opened();
    let (mut w, a, b, _c) = world_with_tree();
    let world = w.id();
    let plan = Transforms
        .prepare_deletion(&mut w, &[a, b])
        .expect("准备删除");
    let (waiting, mut rx) = pending(&session, "del-9", world, plan);
    session.enqueue_delete(waiting).expect("登记待确认");
    let receipt = session.cancel("del-9", "调用方取消").expect("取消");
    assert_eq!(receipt.status, "cancelled");
    assert!(session.pending().is_none());
    assert_eq!(received(&mut rx).status, "cancelled");
    // 已结束的请求不能再次取消，也不会撤回任何已提交修改。
    assert!(session.cancel("del-9", "再次取消").is_none());
    assert_eq!(session.lookup("del-9").unwrap().1.status, "cancelled");
    assert!(session.cancel("unknown", "没有此请求").is_none());
}

#[test]
fn pending_stale_reports_context_changes() {
    let (w, _a, _b, _c) = world_with_tree();
    let world = w.id();
    let info = PendingInfo {
        request: "del-1".to_owned(),
        description: String::new(),
        session: 1,
        document: 7,
        generation: 3,
        tree: 1,
        selection: 2,
        world,
        branches: 1,
        nodes: 2,
        hidden: 0,
        before: versions(),
    };
    let snap = snapshot(world);
    assert_eq!(pending_stale(&info, &snap, 1), None);
    // 连接代数不符或已断开。
    assert!(pending_stale(&info, &snap, 2).unwrap().contains("连接"));
    assert!(
        pending_stale(&info, &snap, NO_CONNECTION)
            .unwrap()
            .contains("连接")
    );
    // 换模。
    let mut switched = snap.clone();
    switched.versions = Some(Versions {
        generation: 4,
        ..versions()
    });
    assert!(pending_stale(&info, &switched, 1).unwrap().contains("文档"));
    // 层级或选区变化：确认期间改选要让旧写入失效。
    let mut restructured = snap.clone();
    restructured.versions = Some(Versions {
        tree: 8,
        ..versions()
    });
    assert!(
        pending_stale(&info, &restructured, 1)
            .unwrap()
            .contains("层级")
    );
    let mut reselected = snap.clone();
    reselected.versions = Some(Versions {
        selection: 9,
        ..versions()
    });
    assert!(
        pending_stale(&info, &reselected, 1)
            .unwrap()
            .contains("选区")
    );
    // 已提交修改或显示状态切换都会让旧确认失效。
    let mut edited = snap.clone();
    edited.versions = Some(Versions {
        commit: 5,
        ..versions()
    });
    assert!(pending_stale(&info, &edited, 1).unwrap().contains("修改"));
    let mut state_switched = snap.clone();
    state_switched.versions = Some(Versions {
        display: 6,
        ..versions()
    });
    assert!(
        pending_stale(&info, &state_switched, 1)
            .unwrap()
            .contains("显示状态")
    );
    // 人开始拖动、出图或弹窗时作废，不在解锁后偷偷执行。
    let mut dragging = snap.clone();
    dragging.idle = false;
    assert!(pending_stale(&info, &dragging, 1).is_some());
    let mut shooting = snap.clone();
    shooting.shot = true;
    assert!(pending_stale(&info, &shooting, 1).is_some());
    let mut modal = snap.clone();
    modal.modal = true;
    assert!(pending_stale(&info, &modal, 1).is_some());
    let mut loading = snap.clone();
    loading.loading = true;
    assert!(pending_stale(&info, &loading, 1).is_some());
}

#[test]
fn auto_request_skips_remembered_ids() {
    let session = Session::new();
    let first = session.auto_request();
    assert_eq!(first, "auto-1");
    session.remember("fp", Receipt::rejected(&first, "失败"));
    assert_eq!(session.auto_request(), "auto-2");
    assert_eq!(session.lookup(&first).unwrap().1.status, "rejected");
}

#[test]
fn sessions_are_isolated_and_have_distinct_instances() {
    let first = Session::default();
    let second = Session::new();
    assert_ne!(first.instance(), second.instance());
    let conn = first.connection_opened();
    assert_eq!(first.current_session(), conn);
    // 另一个会话（另一个窗口）不受影响。
    assert_eq!(second.current_session(), NO_CONNECTION);
    assert!(second.pending().is_none());
}
