//! 同窗协作的会话、版本与冲突控制。写入只在文档线程逐笔提交；等待窗口确认
//! 挂在请求 future 的 oneshot 上，不占文档线程。断连、换模、改选都会作废等待。
use crate::App;
use crate::transform_panel::Action;
use anyhow::{Result, anyhow, ensure};
use bevy_ecs::prelude::Resource;
use bevy_ecs::world::{World, WorldId};
use rayweft_view::transforms::Deletion;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::oneshot;

pub(crate) type ConnectionId = u64;
/// 当前没有已附着的连接。
pub(crate) const NO_CONNECTION: ConnectionId = 0;
/// 窗口确认删除的最长等待时间；超时由命令侧取消等待。
pub(crate) const CONFIRM_TIMEOUT: Duration = Duration::from_secs(300);
/// 已结束请求的回执保留条数；超时重试按请求号取回原结果。
const RECEIPT_LIMIT: usize = 256;

/// 一次成功提交前后可比较的版本快照。选区版本只约束依赖选区的操作。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Versions {
    /// 本窗口协作会话的实例号；两个窗口即使打开同一文件也不会相同。
    pub instance: u64,
    pub document: u64,
    pub generation: u64,
    pub tree: u64,
    pub selection: u64,
    pub commit: u64,
    pub display: u64,
}

impl Versions {
    /// 写命令的预检版本：不含选区与显示状态，避免无关改动阻塞。
    pub(crate) fn expect(&self) -> Expect {
        Expect {
            instance: self.instance,
            document: self.document,
            generation: self.generation,
            tree: self.tree,
            commit: self.commit,
            selection: None,
        }
    }
}

/// 写命令必须带回读取时拿到的预检版本。任一字段与提交时不同就拒绝执行。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Expect {
    /// 窗口实例号（collab_status 的 versions.instance）；跨窗口误用时拒绝。
    pub instance: u64,
    /// 当前文档号（collab_status 的 versions.document）。
    pub document: u64,
    /// 窗口文档世代；换模或重新载入后改变。
    pub generation: u64,
    /// 层级版本（Trees::revision）。
    pub tree: u64,
    /// 已提交修改计数；任何已提交编辑、撤销或重做都会推进。
    pub commit: u64,
    /// 可选：调用方依赖人的当前选区时，带上 collab_selection 返回的 revision。
    /// 只有明确传了才核对；按句柄的无关操作不受改选影响。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<u64>,
}

/// 版本不符时给出可读原因；一致时返回 None。
pub(crate) fn expect_mismatch(now: &Versions, expect: &Expect) -> Option<String> {
    if now.instance != expect.instance {
        return Some(format!(
            "窗口实例不匹配（期望 {}，当前 {}）",
            expect.instance, now.instance
        ));
    }
    if now.document != expect.document || now.generation != expect.generation {
        return Some(format!(
            "文档已切换（文档 {} 世代 {} → 文档 {} 世代 {}）",
            expect.document, expect.generation, now.document, now.generation
        ));
    }
    if now.tree != expect.tree {
        return Some(format!("层级已变化（tree {} → {}）", expect.tree, now.tree));
    }
    if now.commit != expect.commit {
        return Some(format!(
            "文档已被修改（commit {} → {}）",
            expect.commit, now.commit
        ));
    }
    // 只有调用方声明依赖人的当前选区时才核对选区版本；其他操作不受改选影响。
    if let Some(selection) = expect.selection
        && now.selection != selection
    {
        return Some(format!(
            "选区已变化（selection {selection} → {}）",
            now.selection
        ));
    }
    None
}

/// 已提交修改的计数。由文档线程在每次成功且非预览的提交后推进。
#[derive(Resource, Default)]
pub(crate) struct CommitCount(pub u64);

/// 版本钩子：execute_edit 成功提交（含撤销、重做）后调用一次；预览不调用。
pub(crate) fn committed(w: &mut World) {
    let mut count = w.get_resource_or_init::<CommitCount>();
    count.0 = count.0.wrapping_add(1);
}

pub(crate) fn commit_count(w: &World) -> u64 {
    w.get_resource::<CommitCount>().map_or(0, |c| c.0)
}

/// 可追踪回执：请求号、来源、修改目标、前后版本与最终状态。
#[derive(Clone, Debug)]
pub(crate) struct Receipt {
    pub request: String,
    pub status: &'static str,
    pub detail: Option<String>,
    pub before: Option<Versions>,
    pub after: Option<Versions>,
    pub targets: Option<Vec<String>>,
    pub result: Option<Value>,
    pub duplicate: bool,
}

impl Receipt {
    fn base(request: &str, status: &'static str) -> Self {
        Self {
            request: request.to_owned(),
            status,
            detail: None,
            before: None,
            after: None,
            targets: None,
            result: None,
            duplicate: false,
        }
    }
    pub(crate) fn committed(
        request: &str,
        before: Versions,
        after: Option<Versions>,
        targets: Vec<String>,
        result: Value,
    ) -> Self {
        Self {
            before: Some(before),
            after,
            targets: Some(targets),
            result: Some(result),
            ..Self::base(request, "committed")
        }
    }
    pub(crate) fn conflict(
        request: &str,
        detail: impl Into<String>,
        before: Option<Versions>,
        after: Option<Versions>,
    ) -> Self {
        Self {
            detail: Some(detail.into()),
            before,
            after,
            ..Self::base(request, "conflict")
        }
    }
    pub(crate) fn busy(request: &str, detail: impl Into<String>) -> Self {
        Self {
            detail: Some(detail.into()),
            ..Self::base(request, "busy")
        }
    }
    pub(crate) fn rejected(request: &str, detail: impl Into<String>) -> Self {
        Self {
            detail: Some(detail.into()),
            ..Self::base(request, "rejected")
        }
    }
    pub(crate) fn cancelled(request: &str, detail: impl Into<String>) -> Self {
        Self {
            detail: Some(detail.into()),
            ..Self::base(request, "cancelled")
        }
    }
    pub(crate) fn expired(request: &str, detail: impl Into<String>) -> Self {
        Self {
            detail: Some(detail.into()),
            ..Self::base(request, "expired")
        }
    }
    pub(crate) fn pending(request: &str, detail: impl Into<String>) -> Self {
        Self {
            detail: Some(detail.into()),
            ..Self::base(request, "pending")
        }
    }
    pub(crate) fn failed(
        request: &str,
        detail: impl Into<String>,
        before: Versions,
        after: Option<Versions>,
        targets: Vec<String>,
    ) -> Self {
        Self {
            detail: Some(detail.into()),
            before: Some(before),
            after,
            targets: Some(targets),
            ..Self::base(request, "failed")
        }
    }
    /// 重试同号同参时返回原回执，并标明这是重复取回。
    pub(crate) fn as_duplicate(&self) -> Self {
        Self {
            duplicate: true,
            ..self.clone()
        }
    }
    pub(crate) fn json(&self) -> Value {
        let mut map = Map::new();
        map.insert("request".into(), json!(self.request));
        map.insert("source".into(), json!("automation"));
        map.insert("status".into(), json!(self.status));
        if let Some(detail) = &self.detail {
            map.insert("detail".into(), json!(detail));
        }
        if let Some(before) = &self.before {
            map.insert("before".into(), json!(before));
        }
        if let Some(after) = &self.after {
            map.insert("after".into(), json!(after));
        }
        if let Some(targets) = &self.targets {
            map.insert("targets".into(), json!(targets));
        }
        if let Some(result) = &self.result {
            map.insert("result".into(), result.clone());
        }
        if self.duplicate {
            map.insert("duplicate".into(), json!(true));
        }
        Value::Object(map)
    }
}

/// 文档线程读出的只读上下文；不含引用，便于单元测试构造。
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub loading: bool,
    pub document: Option<u64>,
    pub view: bool,
    pub shot: bool,
    pub tree_busy: bool,
    pub modal: bool,
    pub idle: bool,
    pub world: Option<WorldId>,
    pub versions: Option<Versions>,
}

impl Snapshot {
    /// 写入要避开的进行中状态。不含协作审批自身：那只拦新的删除请求。
    pub(crate) fn busy(&self) -> Option<&'static str> {
        if self.loading {
            return Some("正在载入模型");
        }
        if self.document.is_none() {
            return Some("尚未打开文档");
        }
        if !self.view {
            return Some("等待视口");
        }
        if self.shot {
            return Some("正在出图");
        }
        if self.tree_busy {
            return Some("正在编辑实体树或拖动");
        }
        if self.modal {
            return Some("有对话框打开");
        }
        if !self.idle {
            return Some("正在拖动或播放预览");
        }
        None
    }
    /// 读取可能落在未提交的预览上时必须标明。
    pub(crate) fn preview(&self) -> bool {
        self.loading || self.shot || self.tree_busy || self.modal || !self.idle
    }
}

/// 读取当前文档的版本与忙碌状态；只读，不触碰任何编辑会话。
pub(crate) fn snapshot(app: &App) -> Snapshot {
    let model = app.active.as_ref();
    let view = app.view.as_ref();
    let shot = view.is_some_and(|v| v.shot.is_some());
    let modal = view
        .and_then(|v| v.panel.as_ref())
        .is_some_and(|p| p.modal_except_collaboration());
    let idle = model.is_some_and(|m| app.transforms.editing_idle(&m._document.world));
    let versions = model.map(|m| {
        let w = &m._document.world;
        Versions {
            instance: app.collaboration.instance(),
            document: m.id,
            generation: app.generation,
            tree: app.trees.revision(w),
            selection: app.trees.selection_revision(w),
            commit: commit_count(w),
            display: rayweft_view::display::revision(w),
        }
    });
    Snapshot {
        loading: app.loading,
        document: model.map(|m| m.id),
        view: view.is_some(),
        shot,
        tree_busy: app.outliner.model.collaboration_busy(),
        modal,
        idle,
        world: model.map(|m| m._document.world.id()),
        versions,
    }
}

/// 供界面显示与确认框使用的待确认删除摘要。
#[derive(Clone, Debug)]
pub(crate) struct PendingInfo {
    pub request: String,
    pub description: String,
    /// 发起该请求时已附着的连接代数；断连后不再接受确认。
    pub session: ConnectionId,
    pub document: u64,
    pub generation: u64,
    pub tree: u64,
    pub selection: u64,
    pub world: WorldId,
    pub branches: usize,
    pub nodes: usize,
    pub hidden: usize,
    pub before: Versions,
}

/// 等待窗口确认的删除请求。持有冻结的删除计划与回送结果的通道。
pub(crate) struct Pending {
    pub(crate) info: PendingInfo,
    pub(crate) fingerprint: String,
    pub(crate) plan: Deletion,
    pub(crate) reply: oneshot::Sender<Receipt>,
}

impl Pending {
    pub(crate) fn new(
        info: PendingInfo,
        fingerprint: String,
        plan: Deletion,
        reply: oneshot::Sender<Receipt>,
    ) -> Self {
        Self {
            info,
            fingerprint,
            plan,
            reply,
        }
    }
}

struct Stored {
    request: String,
    fingerprint: String,
    receipt: Receipt,
}

#[derive(Default)]
struct State {
    instance: u64,
    next_session: ConnectionId,
    session: Option<ConnectionId>,
    pending: Option<Pending>,
    receipts: VecDeque<Stored>,
    next_auto: u64,
    last_edit: Option<String>,
}

fn remember_locked(state: &mut State, fingerprint: &str, receipt: Receipt) {
    state.receipts.retain(|s| s.request != receipt.request);
    state.receipts.push_back(Stored {
        request: receipt.request.clone(),
        fingerprint: fingerprint.to_owned(),
        receipt,
    });
    while state.receipts.len() > RECEIPT_LIMIT {
        state.receipts.pop_front();
    }
}

/// 每个窗口一份协作会话（克隆共享内部状态，可跨线程）。App.collaboration 与
/// 注册进协作总线的 Session 必须是同一个实例，由组合根创建后克隆传递；
/// `Session::default()`/`Session::new()` 各自创建独立的新会话。
#[derive(Clone)]
pub(crate) struct Session(Arc<Mutex<State>>);

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

/// 每次创建会话生成不同的实例号：随机种子、时间与进程号混合后取低 53 位，
/// 保证在 JavaScript 安全整数范围内可无损往返，且不为零。
fn fresh_instance() -> u64 {
    use std::hash::BuildHasher;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seed = std::collections::hash_map::RandomState::new();
    let value = seed.hash_one((std::process::id(), nanos));
    (value & 0x001f_ffff_ffff_ffff).max(1)
}

impl Session {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            instance: fresh_instance(),
            ..State::default()
        })))
    }
    /// 本会话的窗口实例号；App.collaboration 与注册进协作总线的必须是同一个 Session。
    pub(crate) fn instance(&self) -> u64 {
        self.lock().instance
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }
    /// 新连接附着：返回新的代数并顶掉旧连接，旧连接遗留的待确认立即作废。
    pub(crate) fn connection_opened(&self) -> ConnectionId {
        let mut state = self.lock();
        state.next_session = state.next_session.wrapping_add(1).max(1);
        let id = state.next_session;
        state.session = Some(id);
        if let Some(pending) = state.pending.take() {
            let receipt = Receipt::cancelled(&pending.info.request, "连接已更换，请重新发起");
            let _ = pending.reply.send(receipt.clone());
            remember_locked(&mut state, &pending.fingerprint, receipt);
        }
        id
    }
    /// 连接结束：该连接等待确认的删除立即作废并通知等待者。
    pub(crate) fn connection_closed(&self, connection: ConnectionId) {
        let mut state = self.lock();
        if state.session == Some(connection) {
            state.session = None;
        }
        if state
            .pending
            .as_ref()
            .is_some_and(|p| p.info.session == connection)
        {
            let pending = state.pending.take().expect("刚核对");
            let receipt = Receipt::cancelled(&pending.info.request, "连接已断开，删除请求作废");
            let _ = pending.reply.send(receipt.clone());
            remember_locked(&mut state, &pending.fingerprint, receipt);
        }
    }
    /// 关闭协作或退出窗口：结束当前连接并作废所有等待。
    pub(crate) fn disconnect_all(&self) {
        let mut state = self.lock();
        state.session = None;
        if let Some(pending) = state.pending.take() {
            let receipt = Receipt::cancelled(&pending.info.request, "协作已关闭，删除请求作废");
            let _ = pending.reply.send(receipt.clone());
            remember_locked(&mut state, &pending.fingerprint, receipt);
        }
    }
    pub(crate) fn current_session(&self) -> ConnectionId {
        self.lock().session.unwrap_or(NO_CONNECTION)
    }
    pub(crate) fn pending(&self) -> Option<PendingInfo> {
        self.lock().pending.as_ref().map(|p| p.info.clone())
    }
    pub(crate) fn last_edit(&self) -> Option<String> {
        self.lock().last_edit.clone()
    }
    pub(crate) fn set_last_edit(&self, text: String) {
        self.lock().last_edit = Some(text);
    }
    /// 自动请求号，跳过仍在使用的号。
    pub(crate) fn auto_request(&self) -> String {
        let mut state = self.lock();
        loop {
            state.next_auto = state.next_auto.wrapping_add(1);
            let id = format!("auto-{}", state.next_auto);
            let used = state.receipts.iter().any(|s| s.request == id)
                || state.pending.as_ref().is_some_and(|p| p.info.request == id);
            if !used {
                return id;
            }
        }
    }
    /// 取回已结束请求的原始回执与参数指纹。
    pub(crate) fn lookup(&self, request: &str) -> Option<(String, Receipt)> {
        self.lock()
            .receipts
            .iter()
            .rev()
            .find(|s| s.request == request)
            .map(|s| (s.fingerprint.clone(), s.receipt.clone()))
    }
    pub(crate) fn remember(&self, fingerprint: &str, receipt: Receipt) {
        let mut state = self.lock();
        remember_locked(&mut state, fingerprint, receipt);
    }
    /// 不重新弹窗；仅完全相同的请求可以取回之前的待确认回执。
    fn pending_reply(existing: &Pending, request: &str, fingerprint: &str) -> Receipt {
        if existing.info.request != request {
            Receipt::busy(request, "另一个删除请求正在等待窗口确认")
        } else if existing.fingerprint != fingerprint {
            Receipt::rejected(request, "请求号已用于另一项不同的操作")
        } else {
            Receipt::pending(request, "同一删除请求正在等待窗口确认").as_duplicate()
        }
    }
    /// 登记与断连共用一把锁。若预检和实际入队之间会话结束，不能留下无主的审批。
    pub(crate) fn enqueue_delete(&self, pending: Pending) -> std::result::Result<(), Box<Receipt>> {
        let mut state = self.lock();
        if state.session != Some(pending.info.session) {
            return Err(Box::new(Receipt::cancelled(
                &pending.info.request,
                "连接已断开",
            )));
        }
        if let Some(existing) = &state.pending {
            return Err(Box::new(Self::pending_reply(
                existing,
                &pending.info.request,
                &pending.fingerprint,
            )));
        }
        state.pending = Some(pending);
        Ok(())
    }
    /// 取出待确认请求；请求号必须匹配，防止旧界面确认新请求。
    pub(crate) fn take_pending(&self, request: &str) -> Option<Pending> {
        let mut state = self.lock();
        if state
            .pending
            .as_ref()
            .is_some_and(|p| p.info.request == request)
        {
            state.pending.take()
        } else {
            None
        }
    }
    /// 把回执送给等待者并留存，供同号重试取回。
    pub(crate) fn resolve(
        &self,
        fingerprint: &str,
        reply: oneshot::Sender<Receipt>,
        receipt: Receipt,
    ) {
        let _ = reply.send(receipt.clone());
        let mut state = self.lock();
        remember_locked(&mut state, fingerprint, receipt);
    }
    /// 结束匹配的待确认请求并留存回执；没有匹配返回 false。
    pub(crate) fn finish_pending(&self, request: &str, receipt: Receipt) -> bool {
        let mut state = self.lock();
        if !state
            .pending
            .as_ref()
            .is_some_and(|p| p.info.request == request)
        {
            return false;
        }
        let pending = state.pending.take().expect("刚核对");
        let _ = pending.reply.send(receipt.clone());
        remember_locked(&mut state, &pending.fingerprint, receipt);
        true
    }
    /// 取消匹配的待确认请求；已结束的请求不走这里。
    pub(crate) fn cancel(&self, request: &str, reason: &str) -> Option<Receipt> {
        let receipt = Receipt::cancelled(request, reason);
        self.finish_pending(request, receipt.clone())
            .then_some(receipt)
    }
    /// 每帧核对待确认删除的上下文；不满足立即作废并通知等待者，不占文档线程。
    pub(crate) fn observe(&self, app: &App) {
        let Some(info) = self.pending() else {
            return;
        };
        let now = snapshot(app);
        let Some(reason) = pending_stale(&info, &now, self.current_session()) else {
            return;
        };
        let receipt = Receipt::conflict(&info.request, reason, Some(info.before), None);
        self.finish_pending(&info.request, receipt);
    }
}

/// 待确认删除的上下文是否已经失效；失效时给出可读原因。
pub(crate) fn pending_stale(
    info: &PendingInfo,
    now: &Snapshot,
    live: ConnectionId,
) -> Option<String> {
    if live == NO_CONNECTION || live != info.session {
        return Some("连接已断开，请重新附着后发起".into());
    }
    if now.loading {
        return Some("正在载入模型".into());
    }
    if let Some(reason) = now.busy() {
        return Some(reason.to_owned());
    }
    let Some(versions) = now.versions else {
        return Some("文档已关闭".into());
    };
    if versions.document != info.document
        || versions.generation != info.generation
        || now.world != Some(info.world)
    {
        return Some("文档已切换，请重新确认".into());
    }
    if versions.tree != info.tree {
        return Some("层级已变化，请重新确认".into());
    }
    if versions.commit != info.before.commit {
        return Some("文档已被其他操作修改，请重新确认".into());
    }
    if versions.selection != info.selection {
        return Some("选区已变化，请重新确认".into());
    }
    if versions.display != info.before.display {
        return Some("显示状态已切换，请重新确认".into());
    }
    None
}

/// 写命令的统一入口检查：去重 → 连接 → 忙碌 → 版本。返回本次提交前的版本。
pub(crate) fn gate(
    session: &Session,
    snap: &Snapshot,
    connection: ConnectionId,
    request: &str,
    fingerprint: &str,
    expect: &Expect,
) -> std::result::Result<Versions, Value> {
    if let Some((stored, receipt)) = session.lookup(request) {
        if stored == fingerprint {
            return Err(receipt.as_duplicate().json());
        }
        return Err(Receipt::rejected(request, "请求号已用于另一项不同的操作").json());
    }
    if connection == NO_CONNECTION || session.current_session() != connection {
        return Err(Receipt::cancelled(request, "连接已断开，请重新附着后发起").json());
    }
    if let Some(existing) = session.lock().pending.as_ref() {
        return Err(Session::pending_reply(existing, request, fingerprint).json());
    }
    if let Some(reason) = snap.busy() {
        return Err(Receipt::busy(request, reason).json());
    }
    let Some(now) = snap.versions else {
        return Err(Receipt::busy(request, "尚未打开文档").json());
    };
    if let Some(detail) = expect_mismatch(&now, expect) {
        return Err(Receipt::conflict(request, detail, Some(now), None).json());
    }
    Ok(now)
}

/// 主线程确认入口。只接受当前等待中、同一请求号的删除；确认时重新核对上下文，
/// 通过后才用 execute_collaboration 提交，并把回执送给等待中的请求。
pub(crate) fn decide(app: &mut App, request: &str, approved: bool) -> Result<()> {
    let session = app.collaboration.clone();
    let Some(info) = session.pending() else {
        return Err(anyhow!("没有等待确认的删除请求"));
    };
    ensure!(info.request == request, "删除请求已更换，请重新确认");
    if !approved {
        if let Some(pending) = session.take_pending(request) {
            let receipt = Receipt::rejected(request, "用户拒绝了删除请求");
            session.resolve(&pending.fingerprint, pending.reply, receipt);
        }
        return Ok(());
    }
    let now = snapshot(app);
    let Some(pending) = session.take_pending(request) else {
        return Err(anyhow!("删除请求已失效"));
    };
    let Pending {
        info,
        fingerprint,
        plan,
        reply,
    } = pending;
    if let Some(reason) = pending_stale(&info, &now, session.current_session()) {
        let receipt = Receipt::conflict(request, reason, Some(info.before), None);
        session.resolve(&fingerprint, reply, receipt);
        return Ok(());
    }
    let before = info.before;
    let branches = info.branches;
    let nodes = info.nodes;
    let document = info.document;
    let targets: Vec<String> = plan
        .roots()
        .iter()
        .map(|id| id.to_bits().to_string())
        .collect();
    let api = app.transforms.clone();
    let result = crate::automation::execute_collaboration(
        app,
        document,
        &api,
        Action::DeleteSelection(plan),
    );
    let after = snapshot(app).versions;
    let receipt = match result {
        Ok(cordis_commands::Output::Json(value)) => {
            session.set_last_edit(format!("AI 删除 {branches} 个分支（{nodes} 个节点）"));
            Receipt::committed(request, before, after, targets, value)
        }
        Ok(cordis_commands::Output::Png(_)) => {
            Receipt::failed(request, "意外的非 JSON 输出", before, after, targets)
        }
        Err(err) => Receipt::failed(request, format!("{err:#}"), before, after, targets),
    };
    session.resolve(&fingerprint, reply, receipt);
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/collaboration.rs"]
mod tests;
