use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use grein_core::port::dto::{SubagentSnapshot, SubagentStatus, TuiEngineEvent};
use serde_json::{json, Value};

use super::claude_observer::{encode_claude_project_dir, ClaudeSubagentObserver};
use super::claude_parser::{extract_claude_agent_id_hint, parse_claude_lines};
use super::retention::{is_terminal_expired, Layer1SubagentStore};
use super::{SubagentObserverPort, SubagentWatcher};

fn make_snap(id: &str, role: &str, agent_type: &str) -> SubagentSnapshot {
    SubagentSnapshot {
        id: id.into(),
        role: role.into(),
        agent_type: agent_type.into(),
        model: None,
        activity: Some("running".into()),
        status: SubagentStatus::Running,
        started_at_ms: 1000,
        completed_at_ms: None,
    }
}

fn write_jsonl_lines(path: &Path, lines: &[Value]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    let mut body = String::new();
    for line in lines {
        body.push_str(&serde_json::to_string(line).expect("json"));
        body.push('\n');
    }
    fs::write(path, body).expect("write jsonl");
}

#[tokio::test]
async fn claude_observer_retired_paths_never_relink_after_dismiss_prune_or_evict() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-retire";
    let session_id = "sess-retire";
    let subagents_dir = projects_root
        .join(encode_claude_project_dir(cwd))
        .join(session_id)
        .join("subagents");

    write_jsonl_lines(
        &subagents_dir.join("agent-dis1.jsonl"),
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Dismiss one"}}),
            json!({"type": "result", "sessionId": session_id, "is_error": false}),
        ],
    );
    write_jsonl_lines(
        &subagents_dir.join("agent-evi1.jsonl"),
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Evict one"}}),
            json!({"type": "result", "sessionId": session_id, "is_error": false}),
        ],
    );
    write_jsonl_lines(
        &subagents_dir.join("agent-pru1.jsonl"),
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Prune one"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": "working"}]}}),
        ],
    );

    let observer = ClaudeSubagentObserver::unattached(projects_root);
    observer.bind_thread_session("t-ret", session_id, Some(cwd));
    observer.register_subagent("t-ret", make_snap("sa-dis", "Dismiss", "Explore"));
    observer.note_subagent_prompt("t-ret", "sa-dis", "Dismiss one");
    observer.register_subagent("t-ret", make_snap("sa-evi", "Evict", "Explore"));
    observer.note_subagent_prompt("t-ret", "sa-evi", "Evict one");
    observer.register_subagent("t-ret", make_snap("sa-pru", "Prune", "Explore"));
    observer.note_subagent_prompt("t-ret", "sa-pru", "Prune one");
    observer.poll_once();
    assert_eq!(observer.debug_map_counts(), (3, 3));

    assert!(observer.dismiss_subagent("t-ret", "sa-dis"));
    std::thread::sleep(Duration::from_millis(20));
    let evicted = observer
        .evict_expired_terminal_subagents(Duration::from_millis(10), Duration::from_millis(10));
    assert_eq!(evicted, vec![("t-ret".to_string(), "sa-evi".to_string())]);
    observer.mark_terminal("t-ret", "sa-pru", SubagentStatus::Completed, None);
    assert_eq!(
        observer.prune_terminal_subagents("t-ret"),
        vec!["sa-pru".to_string()]
    );
    assert_eq!(observer.debug_map_counts(), (0, 0));

    observer.register_subagent("t-ret", make_snap("sa-new", "New", "Explore"));
    observer.poll_once();
    assert!(!observer.has_linked_transcript("t-ret", "sa-new"));
    assert!(observer
        .subagent_transcript("t-ret", "sa-new")
        .await
        .is_none());
    assert_eq!(observer.debug_map_counts(), (0, 0));

    write_jsonl_lines(
        &subagents_dir.join("agent-fresh.jsonl"),
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Brand new"}}),
        ],
    );
    observer.poll_once();
    assert!(observer.has_linked_transcript("t-ret", "sa-new"));
    assert_eq!(observer.debug_map_counts(), (1, 1));
    observer.shutdown();
}

#[test]
fn claude_observer_reconcile_parent_idle_drains_unread_bytes_before_classifying() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-drain";
    let session_id = "sess-drain";
    let subagents_dir = projects_root
        .join(encode_claude_project_dir(cwd))
        .join(session_id)
        .join("subagents");

    let file_end = subagents_dir.join("agent-drain-end.jsonl");
    let file_txt = subagents_dir.join("agent-drain-txt.jsonl");
    write_jsonl_lines(
        &file_end,
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "End task"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "tu-1", "name": "Bash", "input": {}}]}}),
        ],
    );
    write_jsonl_lines(
        &file_txt,
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Text task"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "tu-2", "name": "Read", "input": {}}]}}),
        ],
    );

    let observer = ClaudeSubagentObserver::with_timings(
        projects_root,
        Arc::new(|_| {}),
        Duration::from_secs(60),
        Duration::from_millis(20),
    );
    observer.bind_thread_session("t-drain", session_id, Some(cwd));
    observer.register_subagent("t-drain", make_snap("sa-end", "End", "Explore"));
    observer.note_subagent_prompt("t-drain", "sa-end", "End task");
    observer.register_subagent("t-drain", make_snap("sa-txt", "Txt", "Explore"));
    observer.note_subagent_prompt("t-drain", "sa-txt", "Text task");
    observer.poll_once();

    std::thread::sleep(Duration::from_millis(35));
    let mut f_end = fs::OpenOptions::new().append(true).open(&file_end).unwrap();
    writeln!(
        f_end,
        "{}",
        json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tu-1", "content": "ok"}]}})
    )
    .unwrap();
    writeln!(
        f_end,
        "{}",
        json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": "Finished"}]}})
    )
    .unwrap();
    let mut f_txt = fs::OpenOptions::new().append(true).open(&file_txt).unwrap();
    writeln!(
        f_txt,
        "{}",
        json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tu-2", "content": "ok"}]}})
    )
    .unwrap();
    writeln!(
        f_txt,
        "{}",
        json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": "Summary ready"}]}})
    )
    .unwrap();

    let reconciled = observer.reconcile_parent_idle("t-drain", false);
    assert!(
        reconciled.is_empty(),
        "drained final lines must prevent false stale: {reconciled:?}"
    );
    assert_eq!(
        observer.subagent_status("t-drain", "sa-end"),
        Some(SubagentStatus::Completed)
    );
    assert_eq!(
        observer.subagent_status("t-drain", "sa-txt"),
        Some(SubagentStatus::Running)
    );

    std::thread::sleep(Duration::from_millis(35));
    let reconciled_txt = observer.reconcile_parent_idle("t-drain", false);
    assert_eq!(reconciled_txt.len(), 1);
    assert_eq!(reconciled_txt[0].id, "sa-txt");
    assert_eq!(reconciled_txt[0].status, SubagentStatus::Completed);
    assert_eq!(reconciled_txt[0].activity.as_deref(), Some("done"));
    observer.shutdown();
}

#[test]
fn is_confirmed_running_treats_future_mtime_as_fresh_in_both_observers() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let child_log = brain.join("c-fut/.system_generated/logs/transcript.jsonl");
    write_jsonl_lines(&child_log, &[json!({"step_index": 1, "thinking": "live"})]);

    let watcher = SubagentWatcher::with_quiet_threshold(
        brain,
        Arc::new(|_| {}),
        Duration::from_secs(60),
        Duration::from_millis(20),
    );
    watcher.register_subagent("t-fut", make_snap("sa-fut", "Future", "research"));
    watcher.ingest_tool_output(
        "t-fut",
        "sa-fut",
        "Created the following subagent:\n{\"conversationId\":\"c-fut\"}",
    );

    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-fut";
    let session_id = "sess-fut";
    let agent_file = projects_root
        .join(encode_claude_project_dir(cwd))
        .join(session_id)
        .join("subagents")
        .join("agent-fut1.jsonl");
    write_jsonl_lines(
        &agent_file,
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Future"}}),
        ],
    );
    let observer = ClaudeSubagentObserver::with_timings(
        projects_root,
        Arc::new(|_| {}),
        Duration::from_secs(60),
        Duration::from_millis(20),
    );
    observer.bind_thread_session("t-fut", session_id, Some(cwd));
    observer.register_subagent("t-fut", make_snap("sa-fut", "Future", "Explore"));
    observer.poll_once();

    std::thread::sleep(Duration::from_millis(35));
    assert!(!watcher.is_confirmed_running("t-fut", "sa-fut"));
    assert!(!observer.is_confirmed_running("t-fut", "sa-fut"));

    let future_mt = SystemTime::now() + Duration::from_secs(60);
    fs::OpenOptions::new()
        .write(true)
        .open(&child_log)
        .unwrap()
        .set_modified(future_mt)
        .unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&agent_file)
        .unwrap()
        .set_modified(future_mt)
        .unwrap();

    assert!(watcher.is_confirmed_running("t-fut", "sa-fut"));
    assert!(observer.is_confirmed_running("t-fut", "sa-fut"));
    watcher.shutdown();
    observer.shutdown();
}

#[test]
fn is_terminal_expired_requires_completed_at_ms_and_uses_snapshot_fallback() {
    let mut snap = make_snap("sa-exp", "Worker", "research");
    snap.status = SubagentStatus::Completed;
    snap.started_at_ms = 1;
    snap.completed_at_ms = None;
    assert!(!is_terminal_expired(
        &snap,
        None,
        1_000_000_000,
        Duration::ZERO,
        Duration::ZERO,
    ));

    snap.completed_at_ms = Some(1_000);
    assert!(is_terminal_expired(
        &snap,
        None,
        2_000,
        Duration::from_millis(500),
        Duration::from_millis(500),
    ));
    assert!(!is_terminal_expired(
        &snap,
        None,
        1_200,
        Duration::from_millis(500),
        Duration::from_millis(500),
    ));
    assert!(!is_terminal_expired(
        &snap,
        Some(1_900),
        2_000,
        Duration::from_millis(500),
        Duration::from_millis(500),
    ));
}

#[test]
fn watcher_apply_child_deltas_preserves_trailing_lines_after_terminal_state() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let child_log = brain.join("c-trail/.system_generated/logs/transcript.jsonl");
    write_jsonl_lines(
        &child_log,
        &[
            json!({"step_index": 1, "type": "TASK_COMPLETE", "response": "first"}),
            json!({"step_index": 2, "type": "PLANNER_RESPONSE", "response": "TRAILING_LINE_OK"}),
        ],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let watcher = SubagentWatcher::new(
        brain,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
    );
    watcher.register_subagent("t-trail", make_snap("sa-trail", "Trail", "research"));
    watcher.ingest_tool_output(
        "t-trail",
        "sa-trail",
        "Created the following subagent:\n{\"conversationId\":\"c-trail\"}",
    );

    assert_eq!(
        watcher.subagent_status("t-trail", "sa-trail"),
        Some(SubagentStatus::Completed)
    );
    let evs = events.lock().unwrap();
    assert!(
        evs.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentTranscriptUpdated { subagent_id, entries, .. }
                if subagent_id == "sa-trail"
                    && entries.iter().any(|x| x.detail.as_deref() == Some("TRAILING_LINE_OK"))
        )),
        "trailing transcript line in same batch must not be dropped: {evs:?}"
    );
    watcher.shutdown();
}

#[tokio::test]
async fn reregistering_existing_subagent_id_cleans_old_link_state_in_both_observers() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    write_jsonl_lines(
        &brain.join("c-old/.system_generated/logs/transcript.jsonl"),
        &[json!({"step_index": 1, "response": "old child"})],
    );
    write_jsonl_lines(
        &brain.join("c-new/.system_generated/logs/transcript.jsonl"),
        &[json!({"step_index": 1, "response": "new child"})],
    );

    let watcher = SubagentWatcher::unattached(brain);
    watcher.register_subagent("t-r", make_snap("sa-reuse", "Worker", "research"));
    watcher.ingest_tool_output(
        "t-r",
        "sa-reuse",
        "Created the following subagent:\n{\"conversationId\":\"c-old\"}",
    );
    assert!(watcher.has_linked_transcript("t-r", "sa-reuse"));

    watcher.register_subagent("t-r", make_snap("sa-reuse", "Worker", "research"));
    assert!(!watcher.has_linked_transcript("t-r", "sa-reuse"));
    {
        let guard = watcher.state.lock().unwrap();
        assert!(guard.child_to_subagent.is_empty());
        assert!(guard.child_cursors.is_empty());
        assert!(guard.emitted_rich_logs.is_empty());
    }
    watcher.ingest_tool_output(
        "t-r",
        "sa-reuse",
        "Created the following subagent:\n{\"conversationId\":\"c-new\"}",
    );
    assert!(watcher.has_linked_transcript("t-r", "sa-reuse"));
    watcher.shutdown();

    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-reuse";
    let session_id = "sess-reuse";
    let subagents_dir = projects_root
        .join(encode_claude_project_dir(cwd))
        .join(session_id)
        .join("subagents");
    write_jsonl_lines(
        &subagents_dir.join("agent-old.jsonl"),
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Old task"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": "Old done"}]}}),
        ],
    );
    let observer = ClaudeSubagentObserver::unattached(projects_root);
    observer.bind_thread_session("t-cr", session_id, Some(cwd));
    observer.register_subagent("t-cr", make_snap("sa-reuse", "Reuse", "Explore"));
    observer.note_subagent_prompt("t-cr", "sa-reuse", "Old task");
    observer.poll_once();
    assert!(observer.has_linked_transcript("t-cr", "sa-reuse"));
    assert_eq!(observer.debug_map_counts(), (1, 1));

    observer.register_subagent("t-cr", make_snap("sa-reuse", "Reuse", "Explore"));
    assert_eq!(observer.debug_map_counts(), (0, 0));
    assert!(!observer.has_linked_transcript("t-cr", "sa-reuse"));
    assert!(observer
        .subagent_transcript("t-cr", "sa-reuse")
        .await
        .is_none());
    assert_eq!(
        observer.subagent_status("t-cr", "sa-reuse"),
        Some(SubagentStatus::Running)
    );

    write_jsonl_lines(
        &subagents_dir.join("agent-new.jsonl"),
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "New task"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": "New output"}]}}),
        ],
    );
    observer.note_subagent_prompt("t-cr", "sa-reuse", "New task");
    observer.poll_once();
    assert!(observer.has_linked_transcript("t-cr", "sa-reuse"));
    let tx = observer
        .subagent_transcript("t-cr", "sa-reuse")
        .await
        .expect("new transcript");
    assert_eq!(tx.seq, 1);
    assert!(tx
        .entries
        .iter()
        .any(|e| e.detail.as_deref() == Some("New output")));
    assert!(!tx
        .entries
        .iter()
        .any(|e| e.detail.as_deref() == Some("Old done")));
    observer.shutdown();
}

#[test]
fn claude_parser_rejects_null_undefined_hints_and_resets_terminal_on_api_error() {
    assert_eq!(extract_claude_agent_id_hint("agentId: null"), None);
    assert_eq!(extract_claude_agent_id_hint("\"agentId\": \"NULL\""), None);
    assert_eq!(
        extract_claude_agent_id_hint("\"agent_id\": \"undefined\""),
        None
    );
    assert_eq!(extract_claude_agent_id_hint("agent_id: Undefined"), None);
    assert_eq!(
        extract_claude_agent_id_hint("\"agentId\": null, \"agent_id\": \"abc123\"").as_deref(),
        Some("abc123")
    );

    let end_then_err = vec![
        json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "done"}]
            }
        })
        .to_string(),
        json!({"type": "error", "error": "rate limit"}).to_string(),
    ];
    let parsed_err = parse_claude_lines(&end_then_err, HashMap::new(), false, false);
    assert!(parsed_err.terminal_status.is_none());
    assert!(!parsed_err.last_assistant_final_text);
    assert_eq!(parsed_err.entries.len(), 2);

    let end_then_api_err = vec![
        json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "done"}]
            }
        })
        .to_string(),
        json!({"isApiErrorMessage": true, "message": {"content": "api boom"}}).to_string(),
    ];
    let parsed_api_err = parse_claude_lines(&end_then_api_err, HashMap::new(), false, false);
    assert!(parsed_api_err.terminal_status.is_none());
    assert!(!parsed_api_err.last_assistant_final_text);
}

#[test]
fn layer1_store_reconcile_parent_idle_excluding_skips_excluded_unless_forced() {
    let mut store = Layer1SubagentStore::default();
    store.upsert("t-ex", make_snap("sa-keep", "Keep", "research"));
    store.upsert("t-ex", make_snap("sa-stale", "Stale", "research"));
    std::thread::sleep(Duration::from_millis(20));

    let excluded = HashSet::from(["sa-keep".to_string()]);
    let updated =
        store.reconcile_parent_idle_excluding("t-ex", false, Duration::from_millis(10), &excluded);
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].id, "sa-stale");
    assert_eq!(updated[0].status, SubagentStatus::Failed);
    assert_eq!(updated[0].activity.as_deref(), Some("stale · parent idle"));
    assert_eq!(
        store.subagent_status("t-ex", "sa-keep"),
        Some(SubagentStatus::Running)
    );

    let forced =
        store.reconcile_parent_idle_excluding("t-ex", true, Duration::from_millis(10), &excluded);
    assert_eq!(forced.len(), 1);
    assert_eq!(forced[0].id, "sa-keep");
    assert_eq!(forced[0].status, SubagentStatus::Failed);
    assert_eq!(forced[0].activity.as_deref(), Some("cancelled"));
}
