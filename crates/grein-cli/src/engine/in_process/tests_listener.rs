use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use grein_acp::{
    AcpPermissionOption, AcpSpawnConfig, AgentDriver, AgentDriverFactory, DriverEvent,
    StdioAgentDriverFactory,
};
use grein_core::model::{AuthorRole, ConversationNode, NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::TuiEngineEvent;
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use super::super::ports::ThreadUseCasePort;
use super::super::types::parse_typed_id;
use super::listener::{is_thread_in_isolated_worktree, spawn_session_listener};
use super::pty_notifier::is_isolated_worktree_path_with_bases;
use super::{InProcessEngine, SessionListenerCmd};

pub(super) async fn dummy_driver() -> Arc<dyn AgentDriver> {
    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("sh", ["-c", "cat"]);
    factory.spawn(&cfg).await.expect("spawn cat")
}

#[tokio::test]
async fn test_listener_eof_during_solicited_vs_unsolicited_buffered_text() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();

    // Case 1: stream EOF during solicited_in_flight
    let (ev_tx1, ev_rx1) = mpsc::unbounded_channel();
    let (cmd_tx1, cmd_rx1) = mpsc::unbounded_channel();
    let h1 = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s1".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx1,
        cmd_rx1,
    );
    let (done_tx, done_rx) = oneshot::channel();
    let (ack_tx, ack_rx) = oneshot::channel();
    cmd_tx1
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx,
            ack_tx,
        })
        .unwrap();
    ack_rx.await.unwrap();
    drop(ev_tx1);
    let res = done_rx.await.unwrap();
    assert!(res.is_err());
    h1.await.unwrap();

    // Case 2: stream EOF with buffered unsolicited text flushes assistant node
    let (ev_tx2, ev_rx2) = mpsc::unbounded_channel();
    let (_cmd_tx2, cmd_rx2) = mpsc::unbounded_channel();
    engine.set_test_quiet_timeout(Duration::from_secs(10));
    let h2 = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s2".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx2,
        cmd_rx2,
    );
    ev_tx2
        .send(DriverEvent::StreamChunk {
            session_id: "s2".into(),
            text: "unsolicited flushed on EOF".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    drop(ev_tx2);
    h2.await.unwrap();

    let transcript = engine.get_thread_transcript(&main.thread_id).await.unwrap();
    assert!(transcript
        .iter()
        .any(|t| t.role == "assistant" && t.content == "unsolicited flushed on EOF"));

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadError { thread_id, message }
            if thread_id == &main.thread_id && message.contains("ACP stream closed")
    )));
    assert!(events
        .iter()
        .any(|e| matches!(e, TuiEngineEvent::TurnCompleted { .. })));

    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_listener_driver_error_prepare_solicited_permission_and_tool_fallbacks() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    engine.set_test_quiet_timeout(Duration::from_millis(60));
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-mix".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    // 1. Unsolicited stream chunk followed by PermissionRequested clears quiet_deadline
    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-mix".into(),
            text: "waiting on perm".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::PermissionRequested {
            session_id: "s-mix".into(),
            request_id: json!(99),
            tool_call_id: "tc-perm".into(),
            tool_name: "run_cmd".into(),
            kind: None,
            claude_tool_name: None,
            title: "Run".into(),
            args: json!({}),
            options: vec![AcpPermissionOption {
                option_id: "allow".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        })
        .unwrap();
    // Wait longer than quiet_timeout (60ms) -> PermissionRequested cleared quiet_deadline so it didn't finalize yet
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(engine
        .get_thread_transcript(&main.thread_id)
        .await
        .unwrap()
        .is_empty());

    // 2. PrepareSolicited flushes buffered unsolicited text before next turn
    let (prep_tx, prep_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::PrepareSolicited { reply_tx: prep_tx })
        .unwrap();
    let flushed_leaf = prep_rx.await.unwrap();
    assert_ne!(flushed_leaf, leaf);
    assert_eq!(
        engine
            .get_thread_transcript(&main.thread_id)
            .await
            .unwrap()
            .last()
            .map(|t| t.content.as_str()),
        Some("waiting on perm")
    );

    // 3. Unsolicited DriverEvent::Error clears accumulated text & marks error
    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-mix".into(),
            text: "discarded on error".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::Error {
            session_id: Some("s-mix".into()),
            message: "unsolicited err".into(),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 4. ToolCall & ToolCallUpdate fallbacks (empty name + empty title -> "tool", empty name -> active_tool_names, failed + empty output -> status)
    let user_node = ConversationNode::new(
        NodeId::new(),
        Some(flushed_leaf),
        AuthorRole::User,
        "u".into(),
    );
    engine.runtime.storage.insert_node(&user_node).unwrap();
    engine
        .runtime
        .storage
        .update_thread_leaf(&tid, &user_node.id)
        .unwrap();

    let (done_tx, done_rx) = oneshot::channel();
    let (ack_tx, ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: user_node.id,
            done_tx,
            ack_tx,
        })
        .unwrap();
    ack_rx.await.unwrap();

    // ToolCall with empty name + empty title -> "tool", then ToolCallUpdate with empty name & failed + empty output -> "failed"
    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-mix".into(),
            tool_call_id: "tc-a".into(),
            name: "".into(),
            title: "".into(),
            args: json!({}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::ToolCallUpdate {
            session_id: "s-mix".into(),
            tool_call_id: "tc-a".into(),
            name: "".into(),
            title: None,
            status: "failed".into(),
            output: "".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    // ToolCallUpdate for unknown tool_call_id with empty name -> "tool"
    ev_tx
        .send(DriverEvent::ToolCallUpdate {
            session_id: "s-mix".into(),
            tool_call_id: "tc-unknown".into(),
            name: "".into(),
            title: None,
            status: "completed".into(),
            output: "".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    // Solicited DriverEvent::Error -> sets solicited_error_emitted and fails done_rx
    ev_tx
        .send(DriverEvent::Error {
            session_id: Some("s-mix".into()),
            message: "solicited boom".into(),
        })
        .unwrap();
    let err_res = done_rx.await.unwrap();
    assert!(
        matches!(err_res, Err(super::super::types::EngineError::Transport(m)) if m == "solicited boom")
    );

    let (abort_tx, abort_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::AbortSolicited { ack_tx: abort_tx })
        .unwrap();
    assert!(abort_rx.await.unwrap());

    drop(cmd_tx);
    h.await.unwrap();

    let mut events = Vec::new();
    while let Ok(Some(ev)) = timeout(Duration::from_millis(50), rx.recv()).await {
        events.push(ev);
    }
    assert!(events
        .iter()
        .any(|e| matches!(e, TuiEngineEvent::PermissionRequested { .. })));
    assert!(events.iter().any(
        |e| matches!(e, TuiEngineEvent::ToolInvoked { tool_name, .. } if tool_name == "tool")
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ToolResult { tool_name, output, is_error: true, .. }
            if tool_name == "tool" && output == "failed"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ToolResult { tool_name, output, is_error: false, .. }
            if tool_name == "tool" && output.is_empty()
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadError { thread_id, message }
            if thread_id == &main.thread_id && message == "unsolicited err"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ThreadError { thread_id, message }
            if thread_id == &main.thread_id && message == "solicited boom"
    )));

    let _ = driver.shutdown().await;
}

#[test]
fn test_is_isolated_worktree_path_uses_xdg_bases_without_legacy_dot_grein() {
    let temp = tempfile::tempdir().expect("tempdir");
    let worktrees_base = temp.path().join("xdg-data/grein/worktrees");
    let shadow_base = temp.path().join("xdg-cache/grein/shadow");

    let xdg_wt = worktrees_base.join("repo-0123456789abcdef/feat");
    assert!(is_isolated_worktree_path_with_bases(
        &xdg_wt,
        &worktrees_base,
        &shadow_base,
    ));

    let xdg_shadow = shadow_base.join("ws-0123456789abcdef");
    assert!(is_isolated_worktree_path_with_bases(
        &xdg_shadow,
        &worktrees_base,
        &shadow_base,
    ));

    assert!(is_isolated_worktree_path_with_bases(
        Path::new("/custom/grein/worktrees/repo-0123456789abcdef/feat/src"),
        &worktrees_base,
        &shadow_base,
    ));

    assert!(!is_isolated_worktree_path_with_bases(
        Path::new("/tmp/plain-workspace"),
        &worktrees_base,
        &shadow_base,
    ));
    assert!(!is_isolated_worktree_path_with_bases(
        Path::new("/tmp/repo/.grein/worktrees/feat"),
        &worktrees_base,
        &shadow_base,
    ));
    assert!(!is_isolated_worktree_path_with_bases(
        Path::new("/tmp/repo/.grein/shadow/ws"),
        &worktrees_base,
        &shadow_base,
    ));
}

#[cfg(unix)]
#[test]
fn test_is_isolated_worktree_path_detects_canonical_cwd_behind_symlinked_xdg_bases() {
    let temp = tempfile::tempdir().expect("tempdir");
    let real_root = temp.path().join("real");
    let real_shadow_ws = real_root.join("cache/grein/shadow/ws-0123456789abcdef");
    let real_wt_ws = real_root.join("custom-data/worktrees/repo-0123456789abcdef/feat");
    std::fs::create_dir_all(&real_shadow_ws).expect("mkdir real shadow ws");
    std::fs::create_dir_all(&real_wt_ws).expect("mkdir real wt ws");

    let link_root = temp.path().join("link");
    std::os::unix::fs::symlink(&real_root, &link_root).expect("symlink root");

    let symlinked_worktrees_base = link_root.join("custom-data/worktrees");
    let symlinked_shadow_base = link_root.join("cache/grein/shadow");

    let canon_shadow_ws = std::fs::canonicalize(&real_shadow_ws).expect("canon shadow ws");
    assert!(
        is_isolated_worktree_path_with_bases(
            &canon_shadow_ws,
            &symlinked_worktrees_base,
            &symlinked_shadow_base,
        ),
        "canonicalized shadow cwd {} must match symlinked shadow base {}",
        canon_shadow_ws.display(),
        symlinked_shadow_base.display()
    );

    let canon_wt_ws = std::fs::canonicalize(&real_wt_ws).expect("canon wt ws");
    assert!(
        is_isolated_worktree_path_with_bases(
            &canon_wt_ws,
            &symlinked_worktrees_base,
            &symlinked_shadow_base,
        ),
        "canonicalized worktree cwd {} must match symlinked worktrees base {}",
        canon_wt_ws.display(),
        symlinked_worktrees_base.display()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_is_thread_in_isolated_worktree_detects_symlinked_cache_shadow() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let real_cache = temp.path().join("real-cache");
    let real_shadow_ws = real_cache.join("shadow/ws-0123456789abcdef");
    std::fs::create_dir_all(&real_shadow_ws).expect("mkdir real shadow ws");

    let link_cache = temp.path().join("link-cache");
    std::os::unix::fs::symlink(&real_cache, &link_cache).expect("symlink cache");
    std::env::set_var("GREIN_CACHE_DIR", &link_cache);

    let canon_shadow_ws = std::fs::canonicalize(&real_shadow_ws).expect("canon shadow ws");
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let scoped = engine
        .create_root_thread_in_cwd(
            Some("Shadow Thread"),
            Some(&canon_shadow_ws.to_string_lossy()),
        )
        .await
        .expect("create_root_thread_in_cwd");
    let tid = parse_typed_id(&scoped.thread_id).expect("tid");
    assert!(
        is_thread_in_isolated_worktree(&engine.runtime, tid),
        "thread in canonicalized shadow dir {} must be isolated behind symlinked GREIN_CACHE_DIR {}",
        canon_shadow_ws.display(),
        link_cache.display()
    );
}

#[tokio::test]
async fn test_listener_whitespace_only_unsolicited_stream_resets_streaming_status() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    engine.set_test_quiet_timeout(Duration::from_millis(40));

    // 1. Quiet timeout after whitespace-only unsolicited StreamChunk
    let mut rx1 = engine.subscribe_tui_events();
    let (ev_tx1, ev_rx1) = mpsc::unbounded_channel();
    let (cmd_tx1, cmd_rx1) = mpsc::unbounded_channel();
    let h1 = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-ws-quiet".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx1,
        cmd_rx1,
    );
    ev_tx1
        .send(DriverEvent::StreamChunk {
            session_id: "s-ws-quiet".into(),
            text: "   \n".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    drop(cmd_tx1);
    h1.await.unwrap();

    let mut events1 = Vec::new();
    while let Ok(ev) = rx1.try_recv() {
        events1.push(ev);
    }
    assert!(
        events1.iter().any(|e| matches!(
            e,
            TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                if thread_id == &main.thread_id && status == "streaming"
        )),
        "expected streaming status event on quiet-timeout case: {events1:?}"
    );
    assert!(
        events1.iter().any(|e| matches!(
            e,
            TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                if thread_id == &main.thread_id && status == "idle"
        )),
        "expected idle status reset after quiet timeout: {events1:?}"
    );
    assert!(
        events1
            .iter()
            .any(|e| matches!(e, TuiEngineEvent::TurnCompleted { thread_id, .. } if thread_id == &main.thread_id)),
        "expected TurnCompleted after quiet timeout: {events1:?}"
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Idle
    );

    // 2. EOF after whitespace-only unsolicited StreamChunk
    engine.set_test_quiet_timeout(Duration::from_secs(10));
    let mut rx2 = engine.subscribe_tui_events();
    let (ev_tx2, ev_rx2) = mpsc::unbounded_channel();
    let (_cmd_tx2, cmd_rx2) = mpsc::unbounded_channel();
    let h2 = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-ws-eof".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx2,
        cmd_rx2,
    );
    ev_tx2
        .send(DriverEvent::StreamChunk {
            session_id: "s-ws-eof".into(),
            text: " \t\n".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    drop(ev_tx2);
    h2.await.unwrap();

    let mut events2 = Vec::new();
    while let Ok(ev) = rx2.try_recv() {
        events2.push(ev);
    }
    assert!(
        events2.iter().any(|e| matches!(
            e,
            TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                if thread_id == &main.thread_id && status == "idle"
        )),
        "expected idle status reset on EOF: {events2:?}"
    );
    assert!(
        events2
            .iter()
            .any(|e| matches!(e, TuiEngineEvent::TurnCompleted { thread_id, .. } if thread_id == &main.thread_id)),
        "expected TurnCompleted on EOF: {events2:?}"
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Idle
    );

    // 3. PrepareSolicited after whitespace-only unsolicited StreamChunk
    let mut rx3 = engine.subscribe_tui_events();
    let (ev_tx3, ev_rx3) = mpsc::unbounded_channel();
    let (cmd_tx3, cmd_rx3) = mpsc::unbounded_channel();
    let h3 = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-ws-prep".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx3,
        cmd_rx3,
    );
    ev_tx3
        .send(DriverEvent::StreamChunk {
            session_id: "s-ws-prep".into(),
            text: "  \n".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (prep_tx, prep_rx) = oneshot::channel();
    cmd_tx3
        .send(SessionListenerCmd::PrepareSolicited { reply_tx: prep_tx })
        .unwrap();
    let returned_leaf = prep_rx.await.unwrap();
    assert_eq!(returned_leaf, leaf);
    drop(cmd_tx3);
    h3.await.unwrap();

    let mut events3 = Vec::new();
    while let Ok(ev) = rx3.try_recv() {
        events3.push(ev);
    }
    assert!(
        events3.iter().any(|e| matches!(
            e,
            TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                if thread_id == &main.thread_id && status == "idle"
        )),
        "expected idle status reset on PrepareSolicited: {events3:?}"
    );
    assert!(
        events3
            .iter()
            .any(|e| matches!(e, TuiEngineEvent::TurnCompleted { thread_id, .. } if thread_id == &main.thread_id)),
        "expected TurnCompleted on PrepareSolicited: {events3:?}"
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Idle
    );
    assert!(
        engine
            .get_thread_transcript(&main.thread_id)
            .await
            .unwrap()
            .is_empty(),
        "whitespace-only unsolicited chunks must not persist an assistant node"
    );

    let _ = driver.shutdown().await;
}
