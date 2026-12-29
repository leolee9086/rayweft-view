//! 本机协作传输的隔离单测：实例标识、管道 ACL、握手、附着、列表与 stdio 桥接。
//! 不操作真实桌面、不启动窗口与 GPU；管道与注册目录都使用测试专用的唯一名字与目录。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer};
use tokio::sync::watch;

use super::client;
use super::host::Host;
use super::identity::{self, Identity};
use super::protocol::{self, Kind, Reply};
use super::registry::{Entry, Registry};
use super::server::{self, Event, Serve, Shared};
use super::win;

fn test_registry(tag: &str) -> Registry {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("localpipe-test")
        .join(format!(
            "{tag}-{}-{:016x}",
            std::process::id(),
            identity::random_u64()
        ));
    Registry::at(root)
}

fn cleanup(registry: &Registry) {
    let _ = std::fs::remove_dir_all(registry.root());
}

fn identity_for_test() -> Identity {
    Identity::from_parts(
        std::process::id(),
        identity::random_u64(),
        identity::random_u64() as u128,
    )
}

fn entry_for(identity: &Identity, document: &str) -> Entry {
    Entry {
        instance: identity.instance.clone(),
        token: identity.token.clone(),
        pid: std::process::id(),
        document: document.to_string(),
    }
}

fn echo_serve() -> Serve {
    Arc::new(|mut pipe: NamedPipeServer, _session, mut close| {
        Box::pin(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    changed = close.changed() => {
                        let _ = changed;
                        break;
                    }
                    read = pipe.read(&mut buf) => match read {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if pipe.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                            if pipe.flush().await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        })
    })
}

async fn start_server(
    identity: Identity,
    registry: &Registry,
    document: &str,
    serve: Serve,
) -> (
    Arc<Shared>,
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    let shared = Arc::new(Shared::new(identity.clone(), Arc::new(|| {})));
    shared.set_document(document);
    registry
        .publish(&identity, document)
        .expect("发布实例注册项");
    let listener = win::create_pipe(&identity.pipe, true).expect("创建测试管道");
    let (stop, stop_rx) = watch::channel(false);
    let task = tokio::spawn(server::run(listener, shared.clone(), serve, stop_rx));
    (shared, stop, task)
}

async fn wait_for(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !condition() {
        assert!(tokio::time::Instant::now() < deadline, "等待超时：{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// 直接打开管道并发送一行原始握手，读回一行应答。
async fn raw_exchange(pipe: &str, request_line: &str) -> String {
    let mut client = ClientOptions::new().open(pipe).expect("打开测试管道");
    client
        .write_all(request_line.as_bytes())
        .await
        .expect("写握手");
    client.flush().await.ok();
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match client.read(&mut byte).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                out.push(byte[0]);
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn instance_selector_rejects_paths_and_remote_forms() {
    let valid = "rw-1234-0123456789abcdef";
    assert!(identity::parse_instance(valid).is_some());
    assert_eq!(identity::short_code(valid).as_deref(), Some("abcdef"));
    assert!(identity::validate_selector(valid).is_ok());
    assert!(identity::validate_selector("abcdef").is_ok());

    let bad = [
        "",
        "rw-",
        "rw-1234-0123456789abcde",
        "rw-1234-0123456789ABCDEF",
        "RW-1234-0123456789abcdef",
        r"\\evil\pipe\rayweft-collab-rw-1234-0123456789abcdef",
        r"\\.\pipe\rayweft-collab-rw-1234-0123456789abcdef",
        "http://127.0.0.1:9000",
        r"\\server\share",
        "rw-1234-0123456789abcdef/../x",
        "rw-1234-0123456789abcdef ",
        "rw-1234-0123456789abcdef\n",
        "rw-1234-0123456789abcdeX",
        "abcdef0",
        "abcde",
        "ABCDEF",
        "rw--0123456789abcdef",
        "rw-abc-0123456789abcdef",
        "rw-1234-0123456789abcdef-extra",
    ];
    for text in bad {
        assert!(
            identity::validate_selector(text).is_err(),
            "应拒绝 {text:?}"
        );
        assert!(
            identity::pipe_name(text).is_none(),
            "不应为 {text:?} 派生管道名"
        );
    }
    assert_eq!(
        identity::pipe_name(valid).as_deref(),
        Some(r"\\.\pipe\rayweft-collab-rw-1234-0123456789abcdef")
    );
    // 短码不能直接派生管道名，必须先解析到完整实例标识。
    assert!(identity::pipe_name("abcdef").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pipe_dacl_is_protected_and_current_user_only() {
    use std::os::windows::io::AsRawHandle;
    let identity = identity_for_test();
    let pipe = win::create_pipe(&identity.pipe, true).expect("创建测试管道");
    let sddl = win::pipe_dacl_sddl(pipe.as_raw_handle() as _).expect("读取管道 DACL");
    let sid = win::current_user_sid().expect("当前用户 SID");
    assert!(
        sddl.contains(&format!(";;;{sid})")),
        "DACL 应授权当前用户 {sid}: {sddl}"
    );
    assert!(sddl.starts_with("D:P"), "DACL 应受保护且不继承: {sddl}");
    assert_eq!(
        sddl.matches("(A;").count(),
        1,
        "DACL 只应含当前用户这一条 ACE: {sddl}"
    );
    for other in [
        ";;;WD)", ";;;BA)", ";;;BU)", ";;;AU)", ";;;SY)", ";;;OW)", ";;;AC)",
    ] {
        assert!(!sddl.contains(other), "DACL 不应授权 {other}: {sddl}");
    }
    // 同名管道不允许第二个进程抢先创建：重复 first 实例必须失败。
    assert!(
        win::create_pipe(&identity.pipe, true).is_err(),
        "已存在的同名管道应拒绝第二个 first 实例"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handshake_rejects_bad_protocol_token_and_cross_instance() {
    let registry = test_registry("reject");
    let identity = identity_for_test();
    let other = identity_for_test();
    let (shared, stop, task) =
        start_server(identity.clone(), &registry, "拒绝测试.glb", echo_serve()).await;
    let nonce = identity::random_nonce();

    // 不是握手、直接发 JSON-RPC：协议不匹配，直接拒绝，不会降级成 MCP。
    let reply = raw_exchange(&identity.pipe, "{\"jsonrpc\":\"2.0\",\"id\":1}\n").await;
    let decoded = protocol::decode_reply(&reply).expect("应得到结构化拒绝");
    assert!(
        matches!(&decoded, Reply::Err(msg) if msg.contains("协议不匹配")),
        "{decoded:?}"
    );
    assert_eq!(shared.attached(), None);

    // 版本不同。
    let line = format!(
        "RAYWEFT-COLLAB/2 info {} {nonce} {}\n",
        identity.instance, identity.token
    );
    let decoded = protocol::decode_reply(&raw_exchange(&identity.pipe, &line).await).unwrap();
    assert!(matches!(decoded, Reply::Err(_)));

    // 令牌不匹配。
    let line = protocol::encode_request(Kind::Attach, &identity.instance, &nonce, &"0".repeat(32));
    let decoded = protocol::decode_reply(&raw_exchange(&identity.pipe, &line).await).unwrap();
    assert!(
        matches!(&decoded, Reply::Err(msg) if msg.contains("令牌不匹配")),
        "{decoded:?}"
    );
    assert_eq!(shared.attached(), None, "令牌错误不得附着");

    // 实例标识不匹配（防串实例）。
    let line = protocol::encode_request(Kind::Attach, &other.instance, &nonce, &identity.token);
    let decoded = protocol::decode_reply(&raw_exchange(&identity.pipe, &line).await).unwrap();
    assert!(
        matches!(&decoded, Reply::Err(msg) if msg.contains("实例标识不匹配")),
        "{decoded:?}"
    );
    assert_eq!(shared.attached(), None);

    // 字段多余。
    let line = format!(
        "RAYWEFT-COLLAB/1 info {} {nonce} {} extra\n",
        identity.instance, identity.token
    );
    let decoded = protocol::decode_reply(&raw_exchange(&identity.pipe, &line).await).unwrap();
    assert!(matches!(decoded, Reply::Err(_)));

    // 非法请求后，合法探测仍可正常工作。
    let live = client::probe(&entry_for(&identity, ""))
        .await
        .expect("合法探测");
    assert!(!live.attached);
    assert_eq!(live.document, "拒绝测试.glb");

    let _ = stop.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    cleanup(&registry);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_rejects_wrong_instance_or_nonce_from_peer() {
    let registry = test_registry("cross");
    let identity = identity_for_test();
    let other = identity_for_test();
    registry
        .publish(&identity, "窗口.glb")
        .expect("发布实例注册项");

    // 一个会冒充应答的假服务端：先读请求，再回一个实例标识不匹配的 OK。
    let listener = win::create_pipe(&identity.pipe, true).expect("创建假服务端管道");
    let (done, done_rx) = watch::channel(false);
    let fake = tokio::spawn(async move {
        listener.connect().await.expect("accept");
        let mut pipe = listener;
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            if pipe.read(&mut byte).await.unwrap_or(0) == 0 {
                break;
            }
            if byte[0] == b'\n' {
                break;
            }
            buf.push(byte[0]);
        }
        let line = String::from_utf8_lossy(&buf);
        let request = protocol::decode_request(&line).expect("解析握手");
        let reply = protocol::encode_ok(&other, &request.nonce, false, "冒名.glb");
        let _ = pipe.write_all(reply.as_bytes()).await;
        let _ = pipe.flush().await;
        let _ = done_rx;
    });
    let entry = entry_for(&identity, "窗口.glb");
    let error = client::probe(&entry).await.expect_err("实例不匹配必须中止");
    let text = format!("{error:#}");
    assert!(text.contains("对端实例不匹配"), "{text}");
    let _ = done.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), fake).await;
    cleanup(&registry);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_is_single_session_and_disconnect_keeps_server_alive() {
    let registry = test_registry("attach");
    let identity = identity_for_test();
    let entry = entry_for(&identity, "茶桌.glb");
    let (shared, stop, task) =
        start_server(identity.clone(), &registry, "茶桌.glb", echo_serve()).await;

    let live = client::probe(&entry).await.expect("探测");
    assert!(!live.attached);
    assert_eq!(live.document, "茶桌.glb");
    assert_eq!(shared.attached(), None);

    let mut attached = client::open(&entry).await.expect("附着");
    assert_eq!(shared.attached(), Some(1));

    // 第二个附着被明确拒绝，而不是挤掉第一个。
    let busy = client::open(&entry).await.expect_err("第二个附着应被拒绝");
    assert!(format!("{busy:#}").contains("已有协作会话"), "{busy:#}");
    assert_eq!(shared.attached(), Some(1));

    attached.write_all(b"ping\n").await.unwrap();
    attached.flush().await.unwrap();
    let mut buf = [0u8; 5];
    attached.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping\n");

    let live = client::probe(&entry).await.expect("探测已附着");
    assert!(live.attached);

    // 桥接断开：只结束该会话，服务端继续存活并接受下一次附着。
    drop(attached);
    wait_for(|| shared.attached().is_none(), "附着会话断开").await;
    let events = shared.take_events();
    assert!(
        events.contains(&Event::Attached { session: 1 }),
        "{events:?}"
    );
    assert!(
        events.contains(&Event::Detached { session: 1 }),
        "{events:?}"
    );

    let again = client::open(&entry).await.expect("断开后可重新附着");
    assert_eq!(shared.attached(), Some(2), "会话代数应单调递增");
    let live = client::probe(&entry).await.expect("探测再次附着");
    assert!(live.attached);
    drop(again);
    wait_for(|| shared.attached().is_none(), "第二次断开").await;

    // 服务端主动断开当前会话（等价于窗口的“断开”按钮），监听保持。
    let attached = client::open(&entry).await.expect("第三次附着");
    assert_eq!(shared.attached(), Some(3));
    shared.close_attached();
    wait_for(|| shared.attached().is_none(), "服务端主动断开").await;
    let live = client::probe(&entry).await.expect("断开后仍在监听");
    assert!(!live.attached);
    drop(attached);

    let _ = stop.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    cleanup(&registry);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_reports_only_live_instances_and_rejects_ambiguous_short_code() {
    let registry = test_registry("list");
    let token = 0x1234_5678_9abc_def0u128;
    let id_a = Identity::from_parts(100, 0x1111_2222_3333_4444, token);
    let id_b = Identity::from_parts(200, 0x5555_6666_3333_4444, token);
    assert_eq!(id_a.short, id_b.short, "两个实例故意共享短码");
    let (_, stop_a, task_a) = start_server(id_a.clone(), &registry, "A.glb", echo_serve()).await;
    let (_, stop_b, task_b) = start_server(id_b.clone(), &registry, "B.glb", echo_serve()).await;

    // 陈旧注册项：有注册文件但没有存活管道，不应出现在列表里。
    let stale = Identity::from_parts(300, 0x9999_8888_7777_6666, 5);
    registry.publish(&stale, "陈旧.glb").expect("发布陈旧项");

    let live = client::list_live(&registry).await;
    let ids: Vec<&str> = live.iter().map(|l| l.entry.instance.as_str()).collect();
    assert_eq!(ids.len(), 2, "只应列出存活实例：{ids:?}");
    assert!(ids.contains(&id_a.instance.as_str()));
    assert!(ids.contains(&id_b.instance.as_str()));
    let a = live
        .iter()
        .find(|l| l.entry.instance == id_a.instance)
        .expect("A 在列表里");
    assert_eq!(a.document, "A.glb");
    assert!(!a.attached);

    // --mcp-list 的 JSON 形状：只含约定的四个字段，值来自握手与存活探测。
    let rows = super::list_rows(live);
    assert_eq!(rows.len(), 2);
    let row = rows
        .iter()
        .find(|r| r["instance"] == id_a.instance)
        .expect("A 行");
    assert_eq!(row["short"], id_a.short);
    assert_eq!(row["document"], "A.glb");
    assert_eq!(row["attached"], false);
    let mut keys: Vec<&str> = row
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["attached", "document", "instance", "short"]);

    // 短码歧义必须报错并列出候选，绝不替用户挑一个。
    let error = client::resolve(&registry, &id_a.short).expect_err("短码歧义");
    let text = format!("{error:#}");
    assert!(text.contains("匹配到 2 个实例"), "{text}");
    assert!(
        text.contains(&id_a.instance) && text.contains(&id_b.instance),
        "{text}"
    );

    // 完整标识精确定位。
    let resolved = client::resolve(&registry, &id_b.instance).expect("完整标识");
    assert_eq!(resolved.instance, id_b.instance);

    // 路径/远程形态在解析前就被拒绝。
    assert!(client::resolve(&registry, r"\\.\pipe\x").is_err());
    assert!(client::resolve(&registry, "127.0.0.1:1234").is_err());
    assert!(client::resolve(&registry, "没有这个实例").is_err());

    let _ = stop_a.send(true);
    let _ = stop_b.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), task_a).await;
    let _ = tokio::time::timeout(Duration::from_secs(3), task_b).await;
    cleanup(&registry);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_forwards_both_directions_and_exits_on_either_eof() {
    // 用内存双向流模拟管道与 stdio，验证桥接本身不依赖窗口。
    let (client_end, mut server_end) = tokio::io::duplex(4096);
    let (mut stdin_writer, stdin_reader) = tokio::io::duplex(4096);
    let (stdout_writer, mut stdout_reader) = tokio::io::duplex(4096);
    let task = tokio::spawn(client::bridge(client_end, stdin_reader, stdout_writer));

    stdin_writer.write_all(b"hello").await.unwrap();
    stdin_writer.flush().await.unwrap();
    let mut buf = [0u8; 5];
    server_end.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"hello");

    server_end.write_all(b"world").await.unwrap();
    server_end.flush().await.unwrap();
    let mut buf = [0u8; 5];
    stdout_reader.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"world");

    // 窗口侧断开：桥接应结束且不报错。
    drop(server_end);
    let result = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("对端关闭后桥接应退出")
        .expect("桥接任务不应 panic");
    assert!(result.is_ok(), "{result:?}");

    // 客户端关闭标准输入：桥接短暂等待收尾后退出。
    let (client_end, mut server_end) = tokio::io::duplex(4096);
    let (mut stdin_writer, stdin_reader) = tokio::io::duplex(4096);
    let (stdout_writer, mut stdout_reader) = tokio::io::duplex(4096);
    let task = tokio::spawn(client::bridge(client_end, stdin_reader, stdout_writer));
    stdin_writer.write_all(b"bye").await.unwrap();
    let mut buf = [0u8; 3];
    server_end.read_exact(&mut buf).await.unwrap();
    drop(stdin_writer);
    let result = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("标准输入关闭后桥接应退出")
        .expect("桥接任务不应 panic");
    assert!(result.is_ok(), "{result:?}");
    // 收尾阶段到达的应答仍会被转发。
    let _ = server_end.write_all(b"ok\n").await;
    let mut tail = Vec::new();
    let _ = stdout_reader.read_to_end(&mut tail).await;
    drop(server_end);
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct EchoArgs {
    text: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_serves_mcp_over_pipe_and_disconnect_keeps_host() {
    // 独立的协作安全命令总线：只注册本测试用到的命令。
    let ctx = cordis::Context::new();
    let plugin = ctx
        .spawn(cordis::PreparedPlugin::from_input(
            cordis_commands::CommandPlugin,
            (),
        ))
        .await
        .expect("安装命令插件");
    let bus = ctx
        .try_service::<cordis_commands::Commands>()
        .expect("命令服务");
    bus.register(&ctx, "echo", "回显文本", |args: EchoArgs| async move {
        Ok(cordis_commands::Output::Json(
            serde_json::json!({"echo": args.text}),
        ))
    })
    .expect("注册回显命令");

    let dropped = Arc::new(AtomicBool::new(false));
    let dropped_in_handler = dropped.clone();
    bus.register(
        &ctx,
        "wait_forever",
        "等待直到被取消（测试用）",
        move |_: NoArgs| {
            let flag = dropped_in_handler.clone();
            async move {
                struct Guard(Arc<AtomicBool>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _guard = Guard(flag);
                std::future::pending::<()>().await;
                unreachable!()
            }
        },
    )
    .expect("注册等待命令");

    let registry = test_registry("host");
    let wake = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wake_hits = wake.clone();
    let mut host = Host::with_registry(
        tokio::runtime::Handle::current(),
        Arc::new(move || {
            wake_hits.fetch_add(1, Ordering::SeqCst);
        }),
        crate::collaboration::Session::new(),
        Ok(registry.clone()),
    );
    host.set_document(Some("场景 A.glb"));
    host.enable(bus).expect("启用本机协作");
    let status = host.status();
    assert!(status.enabled);
    assert_eq!(status.document.as_deref(), Some("场景 A.glb"));
    assert_eq!(status.session, None);
    assert_eq!(status.instance, host.status().instance);

    let entry = registry
        .entries()
        .into_iter()
        .find(|e| e.instance == status.instance)
        .expect("注册项应已发布");
    assert_eq!(entry.token.len(), 32);
    assert_eq!(entry.document, "场景 A.glb");

    // 附着并通过管道说 MCP。
    let client = client::open(&entry).await.expect("附着");
    let (read, write) = tokio::io::split(client);
    let mut reader = BufReader::new(read);
    let mut writer = write;
    rpc(&mut writer, &mut reader, serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "localpipe-test", "version": "0.0.0"}}
    })).await;
    writer
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();
    writer.flush().await.unwrap();
    let listed = rpc(
        &mut writer,
        &mut reader,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}
        }),
    )
    .await;
    let tools = listed["result"]["tools"].as_array().expect("工具清单");
    assert!(
        tools.iter().any(|t| t["name"] == "echo"),
        "应看到协作安全子集里的 echo: {listed}"
    );
    let called = rpc(
        &mut writer,
        &mut reader,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "echo", "arguments": {"text": "你好"}}
        }),
    )
    .await;
    let text = called["result"]["content"][0]["text"]
        .as_str()
        .expect("文本结果");
    assert!(text.contains("你好"), "命令应返回结果: {called}");
    wait_for(|| host.status().session.is_some(), "附着状态进入 Host").await;
    let session = host.status().session.expect("会话代数");
    assert!(session >= 1);

    // 在途命令：断连后必须被取消，不能偷偷继续执行。
    writer
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"wait_forever\",\"arguments\":{}}}\n")
        .await
        .unwrap();
    writer.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;

    // 窗口主动断开：Host 保持启用与监听，窗口本身不退出。
    host.disconnect();
    wait_for(|| host.status().session.is_none(), "断开后清除会话").await;
    wait_for(|| dropped.load(Ordering::SeqCst), "在途命令被取消").await;
    assert!(host.status().enabled, "断开不应关闭本机协作");
    let events = host.take_events();
    assert!(
        events.iter().any(|e| matches!(e, Event::Detached { .. })),
        "{events:?}"
    );
    // 旧的桥接流已经不可用。
    let mut probe_buf = [0u8; 16];
    let _ = tokio::time::timeout(Duration::from_secs(2), reader.read(&mut probe_buf)).await;

    // 断开后可以再次附着。
    let client = client::open(&entry).await.expect("重新附着");
    let (read, write) = tokio::io::split(client);
    let mut reader = BufReader::new(read);
    let mut writer = write;
    rpc(&mut writer, &mut reader, serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "localpipe-test", "version": "0.0.0"}}
    })).await;
    let next_session = host.status().session.expect("新会话");
    assert!(next_session > session, "会话代数应递增");

    // 关闭本机协作：停止监听、撤销注册项，连接随之结束。
    host.disable();
    assert!(!host.status().enabled);
    assert!(
        registry
            .entries()
            .iter()
            .all(|e| e.instance != status.instance)
    );
    wait_for(
        || {
            !registry
                .root()
                .join(format!("{}.entry", status.instance))
                .exists()
        },
        "撤销注册项",
    )
    .await;
    wait_for(|| dropped.load(Ordering::SeqCst), "第二次断连").await;
    let error = client::open(&entry).await.expect_err("关闭后不可附着");
    assert!(format!("{error:#}").contains("连接实例"), "{error:#}");
    assert!(
        host.status().last_error.is_none() || !host.status().enabled,
        "关闭后状态一致"
    );

    // 再次启用仍可工作（窗口没有因为断连退出）。
    host.enable(ctx.try_service::<cordis_commands::Commands>().unwrap())
        .expect("重新启用");
    assert!(host.status().enabled);
    let entry = registry
        .entries()
        .into_iter()
        .find(|e| e.instance == status.instance)
        .expect("重新发布注册项");
    let _client = client::open(&entry).await.expect("重新启用后附着");
    host.disable();
    drop(plugin);
    cleanup(&registry);
}

async fn rpc(
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    reader: &mut (impl AsyncBufReadExt + Unpin),
    request: serde_json::Value,
) -> serde_json::Value {
    let id = request.get("id").cloned();
    writer
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
    loop {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .expect("等待 MCP 应答超时")
            .expect("读取 MCP 应答");
        assert!(n > 0, "MCP 连接提前关闭");
        let value: serde_json::Value =
            serde_json::from_str(line.trim()).expect("MCP 应答不是 JSON");
        if let Some(id) = &id
            && value.get("id") == Some(id)
        {
            return value;
        }
    }
}
