use std::sync::Arc;
use std::time::Duration;

use grein_core::model::ThreadKind;
use grein_core::port::dto::{AgentSessionListResult, EngineStreamEvent};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use serde_json::{json, Value};

use super::write_executable_script;
use crate::bootstrap::adapter::{EngineClientPort, InitialSessionMode};
use crate::daemon::run_daemon_with_engine;
use crate::engine::{
    dispatch_json_rpc, AcpBackendConfig, AgentSessionPort, AgentTurnPort, EngineClient,
    EngineDependencies, InProcessEngine, ThreadUseCasePort, UnixSocketEngineClient,
};

fn build_engine_with_script(
    cwd: &std::path::Path,
    script: &std::path::Path,
) -> (Arc<SqliteStorage>, InProcessEngine) {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in-memory sqlite"));
    let deps = EngineDependencies::for_storage(
        Arc::clone(&storage) as Arc<dyn SessionRepository>,
        cwd.to_path_buf(),
        Some(AcpBackendConfig {
            command: script.to_string_lossy().into_owned(),
            args: Vec::new(),
            auth_method: None,
            cwd: cwd.to_path_buf(),
        }),
    );
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    (storage, engine)
}

#[cfg(unix)]
#[tokio::test]
async fn list_and_resume_agent_session_loads_history_dedups_and_reuses_empty_thread() {
    let temp = tempfile::tempdir().expect("tempdir");
    let capture = temp.path().join("acp-calls.log");
    let script = write_executable_script(
        temp.path(),
        "mock_acp_load.sh",
        &format!(
            r#"#!/bin/sh
sess_seq=0
while IFS= read -r line; do
    printf '%s\n' "$line" >> "{}"
    rest=${{line#*\"id\":}}; id=${{rest%%,*}}; id=${{id%%\}}*}}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"mock","version":"1.0"}},"authMethods":[],"agentCapabilities":{{"loadSession":true,"sessionCapabilities":{{"list":{{}},"load":true,"resume":true}}}}}}}}\n' "$id"
            ;;
        *'"method":"session/list"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessions":[{{"sessionId":"hist-1","cwd":"{}","title":"Hist One","updatedAt":"2026-12-06T12:00:00Z"}},{{"sessionId":"hist-2","cwd":"{}","title":"Hist Two","updatedAt":"2026-12-06T11:00:00Z"}}]}}}}\n' "$id"
            ;;
        *'"method":"session/load"'*)
            case "$line" in
                *'"sessionId":"hist-1"'*) sid="hist-1" ;;
                *) sid="hist-2" ;;
            esac
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"%s","update":{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":"First "}}}}}}}}\n' "$sid"
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"%s","update":{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":"question"}}}}}}}}\n' "$sid"
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"%s","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"First "}}}}}}}}\n' "$sid"
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"%s","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"answer"}}}}}}}}\n' "$sid"
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"%s","update":{{"sessionUpdate":"available_commands_update","availableCommands":[{{"name":"compact","description":"Compact context"}}]}}}}\n' "$sid"
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"%s","update":{{"sessionUpdate":"plan","entries":[{{"content":"Step 1","status":"completed"}}]}}}}\n' "$sid"
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"models":{{"currentModelId":"claude-sonnet"}}}}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            sess_seq=$((sess_seq+1))
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"new-%s"}}}}\n' "$id" "$sess_seq"
            ;;
    esac
done
"#,
            capture.display(),
            temp.path().display(),
            temp.path().display(),
        ),
    );

    let (storage, engine) = build_engine_with_script(temp.path(), &script);
    let mut events_rx = engine.subscribe_tui_events();

    let group = engine
        .create_group(Some("Workspace Group"), None)
        .await
        .expect("group");
    let listed_from_group = engine
        .list_agent_sessions(&group.thread_id, Some(temp.path().to_str().unwrap()))
        .await
        .expect("list from group");
    assert!(listed_from_group.supported);
    assert_eq!(listed_from_group.sessions.len(), 2);
    assert_eq!(listed_from_group.sessions[0].session_id, "hist-1");

    // Empty agent thread with generic title "Agent 1" should be reused on first resume.
    let empty_agent = engine
        .create_agent_thread(
            None,
            Some(temp.path().to_str().unwrap()),
            Some(&group.thread_id),
            None,
        )
        .await
        .expect("empty agent");
    assert_eq!(empty_agent.title, "Agent 1");

    let resumed_1 = engine
        .resume_agent_session(
            &empty_agent.thread_id,
            "hist-1",
            Some(temp.path().to_str().unwrap()),
            Some("Hist One"),
        )
        .await
        .expect("resume hist-1");
    assert_eq!(resumed_1.thread_id, empty_agent.thread_id);
    assert_eq!(resumed_1.title, "Hist One");

    let transcript_1 = engine
        .get_thread_transcript(&resumed_1.thread_id)
        .await
        .expect("transcript 1");
    assert_eq!(transcript_1.len(), 2);
    assert_eq!(transcript_1[0].role, "user");
    assert_eq!(transcript_1[0].content, "First question");
    assert_eq!(transcript_1[1].role, "assistant");
    assert_eq!(transcript_1[1].content, "First answer");

    // Ensure no Streaming spinner status event was emitted during history replay.
    let mut saw_streaming = false;
    while let Ok(ev) = events_rx.try_recv() {
        if let EngineStreamEvent::ThreadStatusChanged { status, .. } = ev {
            if status == "streaming" {
                saw_streaming = true;
            }
        }
    }
    assert!(
        !saw_streaming,
        "history replay must not emit streaming spinner"
    );

    // Resuming the SAME session_id again deduplicates and does not duplicate thread or turns.
    let dedup = engine
        .resume_agent_session(&empty_agent.thread_id, "hist-1", None, Some("Ignored"))
        .await
        .expect("dedup resume");
    assert_eq!(dedup.thread_id, empty_agent.thread_id);
    let transcript_after_dedup = engine
        .get_thread_transcript(&dedup.thread_id)
        .await
        .expect("transcript dedup");
    assert_eq!(transcript_after_dedup.len(), 2);

    // Resuming a DIFFERENT session_id from a non-empty thread creates a new child Agent thread.
    let resumed_2 = engine
        .resume_agent_session(
            &empty_agent.thread_id,
            "hist-2",
            Some(temp.path().to_str().unwrap()),
            Some("Hist Two"),
        )
        .await
        .expect("resume hist-2");
    assert_ne!(resumed_2.thread_id, empty_agent.thread_id);
    assert_eq!(resumed_2.title, "Hist Two");

    let stored_threads = storage.list_threads().expect("list threads");
    let agent_count = stored_threads
        .iter()
        .filter(|t| t.kind == ThreadKind::Agent)
        .count();
    assert_eq!(agent_count, 2);

    let mut saw_thread_created_with_turns = false;
    while let Ok(ev) = events_rx.try_recv() {
        if let EngineStreamEvent::ThreadCreated { thread } = ev {
            if thread.id == resumed_2.thread_id {
                assert_eq!(thread.turns.len(), 2);
                saw_thread_created_with_turns = true;
            }
        }
    }
    assert!(
        saw_thread_created_with_turns,
        "new resumed thread must emit ThreadCreated with hydrated turns"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn resume_fallback_eager_commands_and_json_rpc_roundtrip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let capture = temp.path().join("rpc-resume.log");
    let script = write_executable_script(
        temp.path(),
        "mock_acp_resume_only.sh",
        &format!(
            r#"#!/bin/sh
while IFS= read -r line; do
    printf '%s\n' "$line" >> "{}"
    rest=${{line#*\"id\":}}; id=${{rest%%,*}}; id=${{id%%\}}*}}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"mock","version":"1.0"}},"authMethods":[],"agentCapabilities":{{"loadSession":false,"sessionCapabilities":{{"list":false,"load":false,"resume":true}}}}}}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"fresh-1"}}}}\n' "$id"
            (sleep 0.03; printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"fresh-1","update":{{"sessionUpdate":"available_commands_update","availableCommands":[{{"name":"review","description":"Review changes"}}]}}}}}}\n') &
            ;;
        *'"method":"session/resume"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"models":{{"currentModelId":"gpt-5"}}}}}}\n' "$id"
            ;;
    esac
done
"#,
            capture.display()
        ),
    );

    let (storage, engine) = build_engine_with_script(temp.path(), &script);
    let main = engine.ensure_main_thread().await.expect("main");

    // 1. JSON-RPC list_agent_sessions when unsupported returns supported=false cleanly.
    let list_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "session.list_agent_sessions",
        "params": { "thread_id": main.thread_id }
    })
    .to_string();
    let list_resp: Value =
        serde_json::from_str(&dispatch_json_rpc(&engine, &list_req).await).expect("json");
    let list_parsed: AgentSessionListResult =
        serde_json::from_value(list_resp["result"].clone()).expect("list dto");
    assert!(!list_parsed.supported);
    assert!(list_parsed.sessions.is_empty());

    // 2. Eager available_commands drain on first agent_options call.
    let opts = engine
        .agent_options(&main.thread_id)
        .await
        .expect("agent_options");
    assert_eq!(opts.available_commands.len(), 1);
    assert_eq!(opts.available_commands[0].name, "review");

    // 3. JSON-RPC resume_agent_session falls back to session/resume and creates a new thread.
    let resume_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session.resume_agent_session",
        "params": {
            "thread_id": main.thread_id,
            "session_id": "resume-ext-99",
            "title": "Resumed Fallback"
        }
    })
    .to_string();
    let resume_resp: Value =
        serde_json::from_str(&dispatch_json_rpc(&engine, &resume_req).await).expect("json");
    assert!(
        resume_resp.get("result").is_some(),
        "expected result, got: {resume_resp}"
    );
    let resumed_id = resume_resp["result"]["thread_id"]
        .as_str()
        .expect("thread_id");
    assert_ne!(resumed_id, main.thread_id);
    assert_eq!(resume_resp["result"]["title"], "Resumed Fallback");

    // 4. Adapter bridge via EngineClientPort::resume_agent_session / list_agent_sessions.
    let engine_arc = Arc::new(engine);
    let client = EngineClient::new(Arc::clone(&engine_arc) as Arc<dyn crate::engine::GreinEngine>);
    let port = EngineClientPort::new_with_mode(client, InitialSessionMode::Agent);
    let port_list = port
        .list_agent_sessions(&main.thread_id, None)
        .await
        .expect("port list");
    assert!(!port_list.supported);

    let port_resumed = tokio::time::timeout(
        Duration::from_secs(2),
        port.resume_agent_session(&main.thread_id, "resume-ext-100", None, Some("Via Port")),
    )
    .await
    .expect("timeout")
    .expect("port resume");
    assert_eq!(port_resumed.title, "Via Port");

    // 5. ensure_acp_session_for_thread resumes persisted acp_session_id when restarted.
    let stored = storage.list_threads().expect("threads");
    let resumed_row = stored
        .iter()
        .find(|t| t.id.0.to_string() == resumed_id)
        .expect("resumed row");
    assert_eq!(resumed_row.acp_session_id.as_deref(), Some("resume-ext-99"));

    let log_contents = std::fs::read_to_string(&capture).expect("read capture");
    assert!(log_contents.contains("\"method\":\"session/resume\""));
}

#[cfg(unix)]
#[tokio::test]
async fn unix_socket_roundtrip_and_ensure_session_resumes_persisted_acp_session_id() {
    let temp = tempfile::tempdir().expect("tempdir");
    let capture = temp.path().join("sock-resume.log");
    let db_path = temp.path().join("session.db");
    let sock_path = temp.path().join("daemon.sock");
    let script = write_executable_script(
        temp.path(),
        "mock_acp_sock.sh",
        &format!(
            r#"#!/bin/sh
while IFS= read -r line; do
    printf '%s\n' "$line" >> "{}"
    rest=${{line#*\"id\":}}; id=${{rest%%,*}}; id=${{id%%\}}*}}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"mock","version":"1.0"}},"authMethods":[],"agentCapabilities":{{"loadSession":false,"sessionCapabilities":{{"list":true,"load":false,"resume":true}}}}}}}}\n' "$id"
            ;;
        *'"method":"session/list"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessions":[{{"sessionId":"sock-sess-1","title":"Socket Chat"}}]}}}}\n' "$id"
            ;;
        *'"method":"session/resume"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"models":{{"currentModelId":"sonnet"}}}}}}\n' "$id"
            ;;
        *'"method":"session/prompt"'*)
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"sock-sess-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"resumed reply"}}}}}}}}\n'
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
            ;;
    esac
done
"#,
            capture.display()
        ),
    );

    let cfg = AcpBackendConfig {
        command: script.to_string_lossy().into_owned(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let engine =
        InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), Some(cfg.clone()))
            .expect("open");
    let main = engine.ensure_main_thread().await.expect("main");

    let daemon = tokio::spawn({
        let sock = sock_path.clone();
        let engine_arc: Arc<dyn crate::engine::GreinEngine> = Arc::new(engine);
        async move {
            let _ = run_daemon_with_engine(sock, engine_arc).await;
        }
    });
    for _ in 0..50 {
        if sock_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");
    let listed = client
        .list_agent_sessions(&main.thread_id, None)
        .await
        .expect("socket list_agent_sessions");
    assert!(listed.supported);
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].session_id, "sock-sess-1");

    let resumed = client
        .resume_agent_session(&main.thread_id, "sock-sess-1", None, Some("Socket Chat"))
        .await
        .expect("socket resume_agent_session");
    assert_eq!(resumed.thread_id, main.thread_id);
    assert_eq!(resumed.title, "Main");

    drop(client);
    daemon.abort();
    let _ = daemon.await;

    // Reopen DB in a fresh engine and verify send_turn_for_thread resumes `sock-sess-1` via session/resume.
    let engine2 = InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), Some(cfg))
        .expect("reopen");
    let _ = crate::engine::AgentTurnPort::send_turn_for_thread(
        &engine2,
        &main.thread_id,
        "continue please",
    )
    .await
    .expect("send turn after reopen");

    let log_contents = std::fs::read_to_string(&capture).expect("read capture");
    let resume_calls = log_contents
        .matches("\"method\":\"session/resume\"")
        .count();
    assert!(
        resume_calls >= 2,
        "expected both socket resume and reopened ensure_acp_session_for_thread to call session/resume, got {resume_calls}"
    );
}
