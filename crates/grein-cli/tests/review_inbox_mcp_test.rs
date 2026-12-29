use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use grein_cli::daemon::run_daemon_with_engine;
use grein_cli::engine::{
    EngineEventPort, GreinEngine, ReviewInboxPort, ThreadUseCasePort, UnixSocketEngineClient,
};
use grein_core::blackboard::{BlackboardEntry, BlackboardEntryKind};
use grein_core::port::dto::EngineStreamEvent;
use grein_core::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItemKind, ReviewItemPriority,
    ReviewItemStatus, UpdateReviewItemInput, UpsertReviewItemInput,
};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::{json, Value};

#[tokio::test]
async fn daemon_rpc_socket_client_roundtrip_and_event_bus_emission() {
    let temp = tempfile::tempdir().expect("tempdir");
    let socket_path = temp.path().join("review_inbox.sock");

    let engine = Arc::new(grein_cli::bootstrap::in_memory_engine().expect("in-memory engine"));
    let mut events_rx = engine
        .subscribe_events()
        .await
        .expect("subscribe")
        .expect("event receiver");

    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&engine) as Arc<dyn GreinEngine>;
    let sock_for_srv = socket_path.clone();
    let server =
        tokio::spawn(async move { run_daemon_with_engine(sock_for_srv, dyn_engine).await });

    for _ in 0..100 {
        if socket_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let client = UnixSocketEngineClient::connect(&socket_path)
        .await
        .expect("connect UnixSocketEngineClient");

    let created = client
        .upsert_review_item(UpsertReviewItemInput {
            kind: ReviewItemKind::Pr,
            title: "Ship ReviewInbox RPC".to_string(),
            summary: "Daemon RPC and UnixSocketEngineClient wiring".to_string(),
            priority: ReviewItemPriority::High,
            target: Some("https://github.com/rira/grein/pull/200".to_string()),
            dedupe_key: Some("pr:rira/grein#200".to_string()),
            workspace_root: Some("/repo/grein".to_string()),
            thread_id: None,
            source_agent: Some("claude".to_string()),
        })
        .await
        .expect("upsert via socket client");

    let ev1 = tokio::time::timeout(Duration::from_secs(2), events_rx.recv())
        .await
        .expect("event 1 timeout")
        .expect("event 1");
    assert!(matches!(
        ev1,
        EngineStreamEvent::ReviewItemUpdated { ref item } if item.id == created.id && item.status == ReviewItemStatus::Pending
    ));

    let fetched = client
        .get_review_item(&created.id)
        .await
        .expect("get via socket")
        .expect("item exists");
    assert_eq!(fetched.id, created.id);
    assert_eq!(fetched.title, "Ship ReviewInbox RPC");

    let updated = client
        .update_review_item(UpdateReviewItemInput {
            id: created.id,
            kind: None,
            status: Some(ReviewItemStatus::InReview),
            priority: Some(ReviewItemPriority::Critical),
            title: None,
            summary: None,
            target: None,
            source_agent: None,
        })
        .await
        .expect("update via socket");
    assert_eq!(updated.status, ReviewItemStatus::InReview);
    assert_eq!(updated.priority, ReviewItemPriority::Critical);

    let ev2 = tokio::time::timeout(Duration::from_secs(2), events_rx.recv())
        .await
        .expect("event 2 timeout")
        .expect("event 2");
    assert!(matches!(
        ev2,
        EngineStreamEvent::ReviewItemUpdated { ref item } if item.id == created.id && item.status == ReviewItemStatus::InReview
    ));

    let listed_open = client
        .list_review_items(ReviewInboxFilter {
            workspace_root: Some("/repo/grein".to_string()),
            ..Default::default()
        })
        .await
        .expect("list open");
    assert_eq!(listed_open.len(), 1);
    assert_eq!(listed_open[0].id, created.id);

    let resolved = client
        .resolve_review_item(ResolveReviewItemInput {
            id: created.id,
            status: ReviewItemStatus::Approved,
            resolution_note: Some("Verified via daemon RPC".to_string()),
        })
        .await
        .expect("resolve via socket");
    assert_eq!(resolved.status, ReviewItemStatus::Approved);
    assert_eq!(
        resolved.resolution_note.as_deref(),
        Some("Verified via daemon RPC")
    );
    assert!(resolved.resolved_at_ms.is_some());

    let ev3 = tokio::time::timeout(Duration::from_secs(2), events_rx.recv())
        .await
        .expect("event 3 timeout")
        .expect("event 3");
    assert!(matches!(
        ev3,
        EngineStreamEvent::ReviewItemUpdated { ref item } if item.id == created.id && item.status == ReviewItemStatus::Approved
    ));

    let open_after = client
        .list_review_items(ReviewInboxFilter::default())
        .await
        .expect("list open after resolve");
    assert!(open_after.is_empty());

    let all_after = client
        .list_review_items(ReviewInboxFilter {
            include_resolved: true,
            ..Default::default()
        })
        .await
        .expect("list all after resolve");
    assert_eq!(all_after.len(), 1);

    server.abort();
}

#[test]
fn grein_mcp_binary_stdio_protocol_security_and_stdout_purity() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("mcp_test.db");

    let mut child = Command::new(assert_cmd::cargo::cargo_bin!("grein"))
        .args(["mcp", "--db"])
        .arg(&db_path)
        .env("GREIN_DATA_DIR", temp.path().join("data"))
        .env("GREIN_STATE_DIR", temp.path().join("state"))
        .env("GREIN_CACHE_DIR", temp.path().join("cache"))
        .env("GREIN_RUNTIME_DIR", temp.path().join("runtime"))
        .env("GREIN_CONFIG_DIR", temp.path().join("config"))
        .env("GREIN_ACP_BIN", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn grein mcp");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    let send_and_read = |stdin: &mut std::process::ChildStdin,
                         reader: &mut BufReader<std::process::ChildStdout>,
                         req: Value|
     -> Value {
        writeln!(stdin, "{req}").expect("write request");
        stdin.flush().expect("flush");
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read response line");
        assert!(n > 0, "expected non-empty response line on stdout");
        serde_json::from_str(line.trim()).expect("stdout line must be pure JSON-RPC")
    };

    let init = send_and_read(
        &mut stdin,
        &mut reader,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "grein");

    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}})
    )
    .expect("write notification");
    stdin.flush().expect("flush notification");

    let tools = send_and_read(
        &mut stdin,
        &mut reader,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
    );
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "tower_upsert_review",
            "tower_update_review",
            "tower_resolve_review",
            "tower_list_inbox",
            "tower_fleet_status",
        ]
    );

    let upsert = send_and_read(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "tower_upsert_review",
                "arguments": {
                    "kind": "blocker",
                    "title": "Decision needed on PR-1",
                    "summary": "Verify schema indexes",
                    "priority": "critical",
                    "target": "crates/grein-core/src/review_inbox.rs",
                    "dedupe_key": "blocker:pr1"
                }
            }
        }),
    );
    assert_eq!(upsert["result"]["isError"], false);
    let item_id = upsert["result"]["structuredContent"]["id"]
        .as_str()
        .expect("item id")
        .to_string();

    let read_item = send_and_read(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "resources/read",
            "params": { "uri": format!("grein://tower/inbox/{item_id}") }
        }),
    );
    let item_json: Value = serde_json::from_str(
        read_item["result"]["contents"][0]["text"]
            .as_str()
            .expect("item text"),
    )
    .expect("parse item json");
    assert_eq!(item_json["id"], item_id);

    let rejected_tool = send_and_read(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "run_shell_command", "arguments": {"command": "id"} }
        }),
    );
    assert_eq!(rejected_tool["error"]["code"], -32601);

    let rejected_method = send_and_read(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "permissions.resolve",
            "params": {"request_id": "1", "allow": true}
        }),
    );
    assert_eq!(rejected_method["error"]["code"], -32601);

    let oversized = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\",\"params\":{{\"pad\":\"{}\"}}}}\n",
        "a".repeat(1024 * 1024 + 64)
    );
    stdin
        .write_all(oversized.as_bytes())
        .expect("write oversized");
    stdin.flush().expect("flush oversized");
    let mut err_line = String::new();
    let n = reader.read_line(&mut err_line).expect("read oversized err");
    assert!(n > 0);
    let err_val: Value = serde_json::from_str(err_line.trim()).expect("oversized json");
    assert_eq!(err_val["error"]["code"], -32600);

    let ping_after = send_and_read(
        &mut stdin,
        &mut reader,
        json!({"jsonrpc": "2.0", "id": 8, "method": "ping", "params": {}}),
    );
    assert_eq!(ping_after["id"], 8);
    assert_eq!(ping_after["result"], json!({}));

    drop(stdin);
    let output = child.wait_with_output().expect("wait grein mcp");
    assert!(
        output.status.success(),
        "grein mcp exited non-zero: {:?}, stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn grein_mcp_binary_over_daemon_socket_broadcasts_review_events() {
    let temp = tempfile::tempdir().expect("tempdir");
    let socket_path = temp.path().join("mcp_daemon.sock");

    let engine = Arc::new(grein_cli::bootstrap::in_memory_engine().expect("in-memory engine"));
    let mut events_rx = engine
        .subscribe_events()
        .await
        .expect("subscribe")
        .expect("event receiver");

    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&engine) as Arc<dyn GreinEngine>;
    let sock_for_srv = socket_path.clone();
    let server =
        tokio::spawn(async move { run_daemon_with_engine(sock_for_srv, dyn_engine).await });

    for _ in 0..100 {
        if socket_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let sock_for_cli = socket_path.clone();
    let temp_root = temp.path().to_path_buf();
    let cli_task = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(assert_cmd::cargo::cargo_bin!("grein"))
            .args(["mcp", "--socket"])
            .arg(&sock_for_cli)
            .env("GREIN_DATA_DIR", temp_root.join("data"))
            .env("GREIN_STATE_DIR", temp_root.join("state"))
            .env("GREIN_CACHE_DIR", temp_root.join("cache"))
            .env("GREIN_RUNTIME_DIR", temp_root.join("runtime"))
            .env("GREIN_CONFIG_DIR", temp_root.join("config"))
            .env("GREIN_ACP_BIN", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn grein mcp --socket");

        let mut stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let mut reader = BufReader::new(stdout);

        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "tower_upsert_review",
                "arguments": {
                    "kind": "decision",
                    "title": "Approve release train",
                    "priority": "high",
                    "dedupe_key": "decision:release"
                }
            }
        });
        writeln!(stdin, "{req}").expect("write");
        stdin.flush().expect("flush");
        let mut line = String::new();
        reader.read_line(&mut line).expect("read");
        let resp: Value = serde_json::from_str(line.trim()).expect("parse resp");
        assert_eq!(resp["result"]["isError"], false);
        let item_id = resp["result"]["structuredContent"]["id"]
            .as_str()
            .expect("id")
            .to_string();

        drop(stdin);
        let output = child.wait_with_output().expect("wait");
        assert!(output.status.success());
        item_id
    });

    let item_id = cli_task.await.expect("cli task join");
    let ev = tokio::time::timeout(Duration::from_secs(2), events_rx.recv())
        .await
        .expect("event timeout")
        .expect("event");
    assert!(matches!(
        ev,
        EngineStreamEvent::ReviewItemUpdated { ref item } if item.id.to_string() == item_id && item.title == "Approve release train"
    ));

    server.abort();
}

#[tokio::test]
async fn grein_mcp_honors_daemon_socket_thread_and_workspace_env_vars_and_reads_blackboard_via_rpc()
{
    let temp = tempfile::tempdir().expect("tempdir");
    let socket_path = temp.path().join("env_mcp_daemon.sock");
    let db_path = temp.path().join("daemon_owned.db");

    let storage = SqliteStorage::open(&db_path).expect("open daemon db");
    storage
        .insert_blackboard_entry(&BlackboardEntry::new(
            "protocol",
            "All MCP resources flow through GreinEngine RPC",
            BlackboardEntryKind::Invariant,
        ))
        .expect("seed blackboard");
    drop(storage);

    let engine = Arc::new(
        grein_cli::bootstrap::open_engine_with_config(&db_path, temp.path().to_path_buf(), None)
            .expect("open engine"),
    );
    let main = engine.ensure_main_thread().await.expect("ensure main");
    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&engine) as Arc<dyn GreinEngine>;
    let sock_for_srv = socket_path.clone();
    let server =
        tokio::spawn(async move { run_daemon_with_engine(sock_for_srv, dyn_engine).await });

    for _ in 0..100 {
        if socket_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let sock_for_cli = socket_path.clone();
    let temp_root = temp.path().to_path_buf();
    let main_thread_id = main.thread_id.clone();
    let cli_task = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(assert_cmd::cargo::cargo_bin!("grein"))
            .args(["mcp"])
            .env("GREIN_DAEMON_SOCKET", &sock_for_cli)
            .env("GREIN_THREAD_ID", &main_thread_id)
            .env("GREIN_WORKSPACE_ROOT", "/repo/injected")
            .env("GREIN_DATA_DIR", temp_root.join("data"))
            .env("GREIN_STATE_DIR", temp_root.join("state"))
            .env("GREIN_CACHE_DIR", temp_root.join("cache"))
            .env("GREIN_RUNTIME_DIR", temp_root.join("runtime"))
            .env("GREIN_CONFIG_DIR", temp_root.join("config"))
            .env("GREIN_ACP_BIN", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn grein mcp with env vars");

        let mut stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let mut reader = BufReader::new(stdout);

        let send = |stdin: &mut std::process::ChildStdin,
                    reader: &mut BufReader<std::process::ChildStdout>,
                    req: Value|
         -> Value {
            writeln!(stdin, "{req}").expect("write");
            stdin.flush().expect("flush");
            let mut line = String::new();
            reader.read_line(&mut line).expect("read");
            serde_json::from_str(line.trim()).expect("parse resp")
        };

        let upsert = send(
            &mut stdin,
            &mut reader,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "tower_upsert_review",
                    "arguments": {
                        "kind": "pr",
                        "title": "Env injected review"
                    }
                }
            }),
        );
        assert_eq!(upsert["result"]["isError"], false);
        assert_eq!(
            upsert["result"]["structuredContent"]["thread_id"],
            main_thread_id
        );
        assert_eq!(
            upsert["result"]["structuredContent"]["workspace_root"],
            "/repo/injected"
        );

        let bb = send(
            &mut stdin,
            &mut reader,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "resources/read",
                "params": { "uri": "grein://workspace/blackboard" }
            }),
        );
        let bb_body: Value = serde_json::from_str(
            bb["result"]["contents"][0]["text"]
                .as_str()
                .expect("bb text"),
        )
        .expect("parse bb");
        assert_eq!(bb_body["workspace_root"], "/repo/injected");
        assert_eq!(bb_body["entries"][0]["key"], "protocol");
        assert!(bb_body["markdown"]
            .as_str()
            .expect("markdown")
            .contains("All MCP resources flow through GreinEngine RPC"));
        assert_eq!(bb_body["open_review_count"], 1);

        drop(stdin);
        let output = child.wait_with_output().expect("wait");
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    });

    cli_task.await.expect("cli task join");
    server.abort();
}
