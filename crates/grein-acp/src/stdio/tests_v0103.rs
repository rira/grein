use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use super::driver::StdioAgentDriverFactory;
use super::parser::{parse_initialize_result, parse_session_list_result, translate_session_update};
use super::protocol::{
    AcpMcpCapabilities, AcpSessionCapabilities, AcpSessionSummary, AcpSpawnConfig, AgentDriver,
    AgentDriverFactory, DriverEvent, JsonRpcNotification,
};
use crate::mcp::AcpMcpServer;

struct TempTestDir(std::path::PathBuf);

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let unique = format!(
            "{}-{}-{}",
            prefix,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn parses_initialize_load_session_and_session_capabilities_variants() {
    let camel = json!({
        "protocolVersion": 1,
        "agentInfo": { "name": "claude-acp", "version": "1.0.0" },
        "agentCapabilities": {
            "loadSession": true,
            "sessionCapabilities": {
                "list": {},
                "load": true,
                "resume": {},
                "fork": false
            }
        }
    });
    let parsed_camel = parse_initialize_result(&camel).expect("parse camelCase");
    assert!(parsed_camel.load_session);
    assert_eq!(
        parsed_camel.session_capabilities,
        AcpSessionCapabilities {
            list: true,
            load: true,
            resume: true,
            fork: false,
        }
    );

    let snake = json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "load_session": true,
            "session_capabilities": {
                "list": true,
                "load": { "supported": false },
                "resume": true,
                "fork": {}
            }
        }
    });
    let parsed_snake = parse_initialize_result(&snake).expect("parse snake_case");
    assert!(parsed_snake.load_session);
    assert_eq!(
        parsed_snake.session_capabilities,
        AcpSessionCapabilities {
            list: true,
            load: false,
            resume: true,
            fork: true,
        }
    );
}

#[test]
fn translates_user_message_chunk_and_parses_session_list() {
    let notif = JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "session/update".into(),
        params: Some(json!({
            "sessionId": "sess-1",
            "update": {
                "sessionUpdate": "user_message_chunk",
                "content": { "type": "text", "text": "hello from history" }
            }
        })),
    };
    assert_eq!(
        translate_session_update(&notif),
        Some((
            "sess-1".to_string(),
            DriverEvent::UserMessageChunk {
                session_id: "sess-1".to_string(),
                text: "hello from history".to_string(),
            }
        ))
    );

    let list_res = json!({
        "sessions": [
            {
                "sessionId": "s-1",
                "cwd": "/tmp/ws",
                "title": "Fix bug",
                "updatedAt": "2026-12-06T00:00:00Z"
            },
            {
                "session_id": "s-2",
                "updated_at": "2026-12-05T00:00:00Z"
            },
            {
                "sessionId": ""
            }
        ]
    });
    let parsed = parse_session_list_result(&list_res).expect("parse session list");
    assert_eq!(
        parsed,
        vec![
            AcpSessionSummary {
                session_id: "s-1".into(),
                cwd: Some("/tmp/ws".into()),
                title: Some("Fix bug".into()),
                updated_at: Some("2026-12-06T00:00:00Z".into()),
            },
            AcpSessionSummary {
                session_id: "s-2".into(),
                cwd: None,
                title: None,
                updated_at: Some("2026-12-05T00:00:00Z".into()),
            }
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_driver_list_load_and_resume_session_roundtrip() {
    let dir = TempTestDir::new("grein-acp-v0103");
    let capture = dir.path().join("capture.jsonl");
    let script = dir.path().join("acp_sessions.sh");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
while IFS= read -r line; do
    printf '%s\n' "$line" >> "{}"
    rest=${{line#*\"id\":}}; id=${{rest%%,*}}; id=${{id%%\}}*}}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"mock","version":"1.0"}},"authMethods":[],"agentCapabilities":{{"loadSession":true,"mcpCapabilities":{{"http":false,"sse":false}},"sessionCapabilities":{{"list":{{}},"load":true,"resume":true}}}}}}}}\n' "$id"
            ;;
        *'"method":"session/list"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessions":[{{"sessionId":"sess-old","cwd":"/tmp/a","title":"Earlier Chat","updatedAt":"2026-12-01T10:00:00Z"}}]}}}}\n' "$id"
            ;;
        *'"method":"session/load"'*)
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"sess-old","update":{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":"Hi "}}}}}}}}\n'
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"sess-old","update":{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":"agent"}}}}}}}}\n'
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"sess-old","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Hello human"}}}}}}}}\n'
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"models":{{"currentModelId":"sonnet"}}}}}}\n' "$id"
            ;;
        *'"method":"session/resume"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"modes":{{"currentModeId":"code"}}}}}}\n' "$id"
            ;;
    esac
done
"#,
            capture.display()
        ),
    )
    .expect("write script");

    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("/bin/sh", [script.to_string_lossy().into_owned()]);
    let driver: Arc<dyn AgentDriver> = factory.spawn(&cfg).await.expect("spawn");
    let init = driver.initialize().await.expect("initialize");
    assert!(init.load_session);
    assert!(init.session_capabilities.list);
    assert!(init.session_capabilities.load);
    assert!(init.session_capabilities.resume);
    assert_eq!(
        init.mcp_capabilities,
        Some(AcpMcpCapabilities {
            http: false,
            sse: false
        })
    );

    let sessions = driver
        .list_sessions(Some(dir.path()))
        .await
        .expect("list_sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "sess-old");
    assert_eq!(sessions[0].title.as_deref(), Some("Earlier Chat"));

    let mcp = vec![
        AcpMcpServer::Stdio {
            name: "local".into(),
            command: "echo".into(),
            args: vec![],
            env: vec![],
        },
        AcpMcpServer::Http {
            name: "remote-http".into(),
            url: "https://example.com".into(),
            headers: vec![],
        },
    ];

    // Load WITHOUT pre-subscribing first: early_events buffer must deliver replayed chunks on subscribe.
    let loaded = driver
        .load_session("sess-old", dir.path(), &mcp)
        .await
        .expect("load_session");
    assert_eq!(loaded.session_id, "sess-old");
    assert_eq!(loaded.current_model_id.as_deref(), Some("sonnet"));

    let mut rx = driver.subscribe_session("sess-old");
    let ev1 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
        .await
        .expect("ev1")
        .expect("some ev1");
    let ev2 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
        .await
        .expect("ev2")
        .expect("some ev2");
    let ev3 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
        .await
        .expect("ev3")
        .expect("some ev3");
    assert_eq!(
        ev1,
        DriverEvent::UserMessageChunk {
            session_id: "sess-old".into(),
            text: "Hi ".into(),
        }
    );
    assert_eq!(
        ev2,
        DriverEvent::UserMessageChunk {
            session_id: "sess-old".into(),
            text: "agent".into(),
        }
    );
    assert_eq!(
        ev3,
        DriverEvent::StreamChunk {
            session_id: "sess-old".into(),
            text: "Hello human".into(),
            parent_tool_use_id: None,
        }
    );

    let resumed = driver
        .resume_session("sess-resumed", dir.path(), &mcp)
        .await
        .expect("resume_session");
    assert_eq!(resumed.session_id, "sess-resumed");
    assert_eq!(resumed.current_mode_id.as_deref(), Some("code"));

    let logged = std::fs::read_to_string(&capture).expect("read capture");
    assert!(!logged.contains("remote-http"), "HTTP MCP must be filtered");
    assert!(logged.contains("local"), "Stdio MCP must be kept");

    driver.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn load_session_rpc_error_discards_partial_replay_events() {
    let script = r#"
while IFS= read -r line; do
    rest=${line#*\"id\":}
    id=${rest%%,*}
    id=${id%%\}*}
    case "$line" in
        *'"method":"session/load"'*)
            printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-fail","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"stale-replay"}}}}\n'
            printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32001,"message":"load failed"}}\n' "$id"
            ;;
    esac
done
"#;
    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("/bin/sh", ["-c", script]);
    let driver = factory.spawn(&cfg).await.expect("spawn");

    let err = driver
        .load_session("sess-fail", Path::new("/tmp"), &[])
        .await
        .expect_err("load_session must fail on JSON-RPC error");
    assert!(err.to_string().contains("load failed"));

    let mut rx = driver.subscribe_session("sess-fail");
    assert_eq!(
        rx.try_recv().ok(),
        None,
        "partial replay events from failed load_session must be discarded"
    );

    driver.shutdown().await.expect("shutdown");
}
