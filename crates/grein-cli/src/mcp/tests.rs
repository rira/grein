use std::sync::Arc;

use grein_core::blackboard::{BlackboardEntry, BlackboardEntryKind};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::{json, Value};

use super::resources::{
    URI_TOWER_FLEET, URI_TOWER_INBOX, URI_TOWER_INBOX_TEMPLATE, URI_WORKSPACE_BLACKBOARD,
};
use super::tools::ALLOWED_TOOLS;
use super::{McpServer, MAX_MCP_FRAME_BYTES};
use crate::engine::{GreinEngine, InProcessEngine, ThreadUseCasePort};

async fn send_rpc(server: &McpServer, request: Value) -> Value {
    let raw = server
        .dispatch_line(&request.to_string())
        .await
        .expect("expected JSON-RPC response");
    serde_json::from_str(&raw).expect("valid JSON-RPC response")
}

#[tokio::test]
async fn mcp_lifecycle_initialize_notification_and_ping() {
    let engine = Arc::new(InProcessEngine::in_memory().expect("in-memory engine"));
    let server = McpServer::new(engine as Arc<dyn GreinEngine>, None);

    let init = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0.0" }
            }
        }),
    )
    .await;
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init["result"]["serverInfo"]["name"], "grein");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["resources"].is_object());

    let notification_resp = server
        .dispatch_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}"#)
        .await;
    assert!(
        notification_resp.is_none(),
        "notifications without id must produce zero stdout output"
    );

    let ping = send_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping", "params": {}}),
    )
    .await;
    assert_eq!(ping["id"], 2);
    assert_eq!(ping["result"], json!({}));
}

#[tokio::test]
async fn mcp_tools_list_exposes_exact_five_allowed_tools_and_all_work() {
    let engine = Arc::new(InProcessEngine::in_memory().expect("in-memory engine"));
    let main = engine.ensure_main_thread().await.expect("ensure main");
    let server = McpServer::new(engine as Arc<dyn GreinEngine>, None);

    let tools_resp = send_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 10, "method": "tools/list", "params": {}}),
    )
    .await;
    let listed_names: Vec<&str> = tools_resp["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(listed_names, ALLOWED_TOOLS);

    let upsert = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "tower_upsert_review",
                "arguments": {
                    "kind": "pr",
                    "title": "Add ReviewInbox MCP server",
                    "summary": "Implements durable SQLite review inbox and stdio MCP.",
                    "priority": "high",
                    "target": "https://github.com/rira/grein/pull/101",
                    "dedupe_key": "pr:rira/grein#101",
                    "workspace_root": "/repo/grein",
                    "thread_id": main.thread_id,
                    "source_agent": "claude"
                }
            }
        }),
    )
    .await;
    assert_eq!(upsert["result"]["isError"], false);
    let item_id = upsert["result"]["structuredContent"]["id"]
        .as_str()
        .expect("item id")
        .to_string();
    assert_eq!(upsert["result"]["structuredContent"]["status"], "pending");

    let updated = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "tower_update_review",
                "arguments": {
                    "id": item_id,
                    "status": "in_review",
                    "priority": "critical"
                }
            }
        }),
    )
    .await;
    assert_eq!(updated["result"]["isError"], false);
    assert_eq!(
        updated["result"]["structuredContent"]["status"],
        "in_review"
    );
    assert_eq!(
        updated["result"]["structuredContent"]["priority"],
        "critical"
    );

    let listed = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "tower_list_inbox",
                "arguments": {
                    "workspace_root": "/repo/grein",
                    "limit": 10
                }
            }
        }),
    )
    .await;
    assert_eq!(listed["result"]["isError"], false);
    assert_eq!(listed["result"]["structuredContent"]["counts"]["open"], 1);
    assert_eq!(
        listed["result"]["structuredContent"]["items"][0]["id"],
        item_id
    );

    let fleet = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "tower_fleet_status",
                "arguments": {}
            }
        }),
    )
    .await;
    assert_eq!(fleet["result"]["isError"], false);
    assert!(fleet["result"]["structuredContent"]["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .any(|t| t["thread_id"] == main.thread_id));
    assert_eq!(
        fleet["result"]["structuredContent"]["review_inbox"]["in_review"],
        1
    );

    let resolved = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": "tower_resolve_review",
                "arguments": {
                    "id": item_id,
                    "status": "approved",
                    "resolution_note": "Looks clean and verified"
                }
            }
        }),
    )
    .await;
    assert_eq!(resolved["result"]["isError"], false);
    assert_eq!(
        resolved["result"]["structuredContent"]["status"],
        "approved"
    );
    assert_eq!(
        resolved["result"]["structuredContent"]["resolution_note"],
        "Looks clean and verified"
    );
    assert!(resolved["result"]["structuredContent"]["resolved_at_ms"].is_i64());
}

#[tokio::test]
async fn mcp_resources_list_templates_and_read_all_four_resources() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("session.db");

    let storage = SqliteStorage::open(&db_path).expect("open db");
    storage
        .insert_blackboard_entry(&BlackboardEntry::new(
            "architecture",
            "Hexagonal two-tier isolation",
            BlackboardEntryKind::Decision,
        ))
        .expect("insert blackboard");
    drop(storage);

    let engine = Arc::new(
        InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), None)
            .expect("open engine"),
    );
    engine.ensure_main_thread().await.expect("ensure main");
    let server = McpServer::new(engine as Arc<dyn GreinEngine>, Some(db_path));

    let res_list = send_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 20, "method": "resources/list", "params": {}}),
    )
    .await;
    let uris: Vec<&str> = res_list["result"]["resources"]
        .as_array()
        .expect("resources")
        .iter()
        .filter_map(|r| r["uri"].as_str())
        .collect();
    assert_eq!(
        uris,
        vec![URI_TOWER_INBOX, URI_TOWER_FLEET, URI_WORKSPACE_BLACKBOARD]
    );

    let templates = send_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 21, "method": "resources/templates/list", "params": {}}),
    )
    .await;
    assert_eq!(
        templates["result"]["resourceTemplates"][0]["uriTemplate"],
        URI_TOWER_INBOX_TEMPLATE
    );

    let created = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "tower_upsert_review",
                "arguments": {
                    "kind": "artifact",
                    "title": "Architecture summary",
                    "target": "docs/architecture.md"
                }
            }
        }),
    )
    .await;
    let item_id = created["result"]["structuredContent"]["id"]
        .as_str()
        .expect("item id");

    let inbox_res = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 23,
            "method": "resources/read",
            "params": { "uri": URI_TOWER_INBOX }
        }),
    )
    .await;
    let inbox_body: Value = serde_json::from_str(
        inbox_res["result"]["contents"][0]["text"]
            .as_str()
            .expect("inbox text"),
    )
    .expect("parse inbox json");
    assert_eq!(inbox_body["counts"]["total"], 1);

    let item_uri = format!("grein://tower/inbox/{item_id}");
    let item_res = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 24,
            "method": "resources/read",
            "params": { "uri": item_uri }
        }),
    )
    .await;
    let item_body: Value = serde_json::from_str(
        item_res["result"]["contents"][0]["text"]
            .as_str()
            .expect("item text"),
    )
    .expect("parse item json");
    assert_eq!(item_body["id"], item_id);
    assert_eq!(item_body["title"], "Architecture summary");

    let fleet_res = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 25,
            "method": "resources/read",
            "params": { "uri": URI_TOWER_FLEET }
        }),
    )
    .await;
    let fleet_body: Value = serde_json::from_str(
        fleet_res["result"]["contents"][0]["text"]
            .as_str()
            .expect("fleet text"),
    )
    .expect("parse fleet json");
    assert_eq!(fleet_body["review_inbox"]["pending"], 1);

    let bb_res = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 26,
            "method": "resources/read",
            "params": { "uri": URI_WORKSPACE_BLACKBOARD }
        }),
    )
    .await;
    let bb_body: Value = serde_json::from_str(
        bb_res["result"]["contents"][0]["text"]
            .as_str()
            .expect("blackboard text"),
    )
    .expect("parse blackboard json");
    assert_eq!(bb_body["entries"][0]["key"], "architecture");
    assert!(bb_body["markdown"]
        .as_str()
        .expect("markdown")
        .contains("Hexagonal two-tier isolation"));
    assert_eq!(bb_body["open_review_count"], 1);
}

#[tokio::test]
async fn mcp_rejects_forbidden_methods_forbidden_tools_and_oversized_frames() {
    let engine = Arc::new(InProcessEngine::in_memory().expect("in-memory engine"));
    let server = McpServer::new(engine as Arc<dyn GreinEngine>, None);

    for forbidden_method in [
        "permissions.resolve",
        "policy.set_approval_mode",
        "session.pty_write",
        "pty_write",
        "session.shell",
        "run_shell_command",
        "session.send_turn",
        "send_turn",
        "session.delete_thread",
        "review.upsert",
    ] {
        let resp = send_rpc(
            &server,
            json!({
                "jsonrpc": "2.0",
                "id": 30,
                "method": forbidden_method,
                "params": {}
            }),
        )
        .await;
        assert_eq!(
            resp["error"]["code"], -32601,
            "forbidden method `{forbidden_method}` must be rejected with -32601: {resp}"
        );
    }

    for forbidden_tool in [
        "permissions.resolve",
        "policy.set_approval_mode",
        "pty_write",
        "run_shell_command",
        "send_turn",
        "delete_thread",
        "delete_review",
    ] {
        let resp = send_rpc(
            &server,
            json!({
                "jsonrpc": "2.0",
                "id": 31,
                "method": "tools/call",
                "params": {
                    "name": forbidden_tool,
                    "arguments": {}
                }
            }),
        )
        .await;
        assert_eq!(
            resp["error"]["code"], -32601,
            "forbidden tool `{forbidden_tool}` must be rejected with -32601: {resp}"
        );
    }

    let unsafe_target = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 32,
            "method": "tools/call",
            "params": {
                "name": "tower_upsert_review",
                "arguments": {
                    "kind": "artifact",
                    "title": "XSS attempt",
                    "target": "javascript:alert(1)"
                }
            }
        }),
    )
    .await;
    assert_eq!(unsafe_target["result"]["isError"], true);

    assert_eq!(MAX_MCP_FRAME_BYTES, 1024 * 1024);
    let oversized_server = server.with_max_frame_bytes(64);
    let oversized_line = format!(
        "{}\n{}\n",
        "x".repeat(128),
        r#"{"jsonrpc":"2.0","id":33,"method":"ping","params":{}}"#
    );
    let mut output = Vec::new();
    oversized_server
        .serve(oversized_line.as_bytes(), &mut output)
        .await
        .expect("serve must reject oversized frame without panicking");
    let lines: Vec<&str> = std::str::from_utf8(&output)
        .expect("utf8 output")
        .lines()
        .collect();
    assert_eq!(lines.len(), 2);
    let first: Value = serde_json::from_str(lines[0]).expect("parse error frame");
    assert_eq!(first["error"]["code"], -32600);
    assert!(first["error"]["message"]
        .as_str()
        .expect("msg")
        .contains("exceeds maximum size"));
    let second: Value = serde_json::from_str(lines[1]).expect("parse subsequent ping");
    assert_eq!(second["id"], 33);
    assert_eq!(second["result"], json!({}));
}
