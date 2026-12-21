use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use grein_core::port::dto::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntryKind, TuiEngineEvent,
};
use serde_json::{json, Value};

use super::claude_observer::encode_claude_project_dir;
use super::{ClaudeSubagentObserver, SubagentObserverPort, SubagentWatcher};

fn write_jsonl(path: &Path, lines: &[Value]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    let mut body = String::new();
    for l in lines {
        body.push_str(&serde_json::to_string(l).expect("json"));
        body.push('\n');
    }
    fs::write(path, body).expect("write jsonl");
}

fn append_jsonl(path: &Path, line: &Value) {
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open append");
    writeln!(f, "{}", serde_json::to_string(line).expect("json")).expect("append line");
}

fn snap(id: &str, role: &str) -> SubagentSnapshot {
    SubagentSnapshot {
        id: id.to_string(),
        role: role.to_string(),
        agent_type: "Explore".to_string(),
        model: None,
        activity: Some("running".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 1_700_000_000_000,
        completed_at_ms: None,
    }
}

#[test]
fn encode_claude_project_dir_matches_claude_cli_convention() {
    assert_eq!(
        encode_claude_project_dir("/home/richard/projects/grein"),
        "-home-richard-projects-grein"
    );
    assert_eq!(
        encode_claude_project_dir("/home/richard/projects/grein/"),
        "-home-richard-projects-grein"
    );
    assert_eq!(
        encode_claude_project_dir("/tmp/my.repo_1"),
        "-tmp-my-repo-1"
    );
    assert_eq!(encode_claude_project_dir("/"), "-");
}

#[tokio::test]
async fn claude_observer_handles_missing_dirs_gracefully() {
    let temp = tempfile::tempdir().expect("tempdir");
    let missing = temp.path().join("does-not-exist");
    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let observer = ClaudeSubagentObserver::new(
        missing,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
    );

    assert!(observer.accepts_claude_subagents());
    observer.bind_thread_session("t-1", "sess-missing", Some("/repo/work"));
    observer.register_subagent("t-1", snap("sa-1", "Explorer"));
    observer.poll_once();

    assert!(!observer.is_confirmed_running("t-1", "sa-1"));
    assert!(observer.subagent_transcript("t-1", "sa-1").await.is_none());
    assert!(events.lock().unwrap().is_empty());
    observer.shutdown();
}

#[tokio::test]
async fn claude_observer_tails_agent_jsonl_dedups_prompt_and_streams_incremental_deltas() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/home/user/workspace/my.app";
    let encoded = encode_claude_project_dir(cwd);
    let session_id = "claude-sess-42";
    let agent_file = projects_root
        .join(&encoded)
        .join(session_id)
        .join("subagents")
        .join("agent-a1b2c3.jsonl");

    write_jsonl(
        &agent_file,
        &[
            json!({
                "type": "user",
                "sessionId": session_id,
                "timestamp": "2026-12-19T00:10:00Z",
                "message": {
                    "role": "user",
                    "content": "Inspect the auth module"
                }
            }),
            json!({
                "type": "assistant",
                "sessionId": session_id,
                "timestamp": "2026-12-19T00:10:01Z",
                "message": {
                    "role": "assistant",
                    "model": "claude-sonnet-4-5@20250929",
                    "content": [
                        {"type": "thinking", "thinking": "Checking src/auth.rs"},
                        {"type": "tool_use", "id": "tu-1", "name": "Read", "input": {"file_path": "src/auth.rs"}}
                    ]
                }
            }),
            json!({
                "type": "user",
                "sessionId": session_id,
                "timestamp": "2026-12-19T00:10:02Z",
                "message": {
                    "role": "user",
                    "content": [
                        {"type": "tool_result", "tool_use_id": "tu-1", "content": "pub fn login() {}", "is_error": false}
                    ]
                }
            }),
        ],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let observer = ClaudeSubagentObserver::with_timings(
        projects_root,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
        Duration::from_secs(60),
        Duration::from_secs(60),
    );

    observer.bind_thread_session("t-claude", session_id, Some(cwd));
    observer.register_subagent("t-claude", snap("toolu-parent-1", "Auth Explorer"));
    observer.note_subagent_prompt("t-claude", "toolu-parent-1", "Inspect the auth module");
    observer.note_layer1_transcript_seq("t-claude", "toolu-parent-1", 4);

    observer.poll_once();
    assert!(observer.is_confirmed_running("t-claude", "toolu-parent-1"));
    assert!(observer.has_linked_transcript("t-claude", "toolu-parent-1"));

    {
        let evs = events.lock().unwrap();
        let initial_tx = evs
            .iter()
            .find_map(|e| match e {
                TuiEngineEvent::SubagentTranscriptUpdated {
                    thread_id,
                    subagent_id,
                    seq,
                    entries,
                    replace,
                    has_rich_log,
                } if thread_id == "t-claude" && subagent_id == "toolu-parent-1" => {
                    Some((*seq, entries.clone(), *replace, *has_rich_log))
                }
                _ => None,
            })
            .expect("initial SubagentTranscriptUpdated");
        assert_eq!(initial_tx.0, 5, "seq must be strictly > layer1 seq 4");
        assert!(initial_tx.2, "initial link must use replace=true");
        assert!(initial_tx.3, "has_rich_log must be true");
        let prompt_count = initial_tx
            .1
            .iter()
            .filter(|e| e.kind == SubagentTranscriptEntryKind::Status && e.title == "Prompt")
            .count();
        assert_eq!(prompt_count, 1, "Prompt must not be duplicated");
        assert!(initial_tx
            .1
            .iter()
            .any(|e| e.kind == SubagentTranscriptEntryKind::Thought));
        assert!(initial_tx
            .1
            .iter()
            .any(|e| e.kind == SubagentTranscriptEntryKind::ToolCall && e.title == "Read"));
        assert!(initial_tx
            .1
            .iter()
            .any(|e| e.kind == SubagentTranscriptEntryKind::ToolCall && e.title == "Read result"));
        assert!(evs.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentUpdated { subagent, .. }
                if subagent.id == "toolu-parent-1" && subagent.model.as_deref() == Some("claude-sonnet-4-5")
        )));
    }

    append_jsonl(
        &agent_file,
        &json!({
            "type": "assistant",
            "sessionId": session_id,
            "timestamp": "2026-12-19T00:10:03Z",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "tool_use", "id": "tu-2", "name": "Bash", "input": {"command": "false"}},
                ]
            }
        }),
    );
    append_jsonl(
        &agent_file,
        &json!({
            "type": "user",
            "sessionId": session_id,
            "timestamp": "2026-12-19T00:10:04Z",
            "message": {
                "role": "user",
                "content": [
                    {"type": "tool_result", "tool_use_id": "tu-2", "content": "exit code 1", "is_error": true},
                ]
            }
        }),
    );
    append_jsonl(
        &agent_file,
        &json!({
            "type": "assistant",
            "sessionId": session_id,
            "timestamp": "2026-12-19T00:10:05Z",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "Found auth issue."}
                ]
            }
        }),
    );

    observer.poll_once();

    let tx_events: Vec<(u64, bool, Vec<SubagentTranscriptEntryKind>)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            TuiEngineEvent::SubagentTranscriptUpdated {
                subagent_id,
                seq,
                replace,
                entries,
                ..
            } if subagent_id == "toolu-parent-1" => Some((
                *seq,
                *replace,
                entries.iter().map(|i| i.kind).collect(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(tx_events.len(), 2);
    assert_eq!(tx_events[1].0, 6);
    assert!(!tx_events[1].1, "incremental append uses replace=false");
    assert!(tx_events[1].2.contains(&SubagentTranscriptEntryKind::Error));
    assert!(tx_events[1].2.contains(&SubagentTranscriptEntryKind::Message));

    let fetched = observer
        .subagent_transcript("t-claude", "toolu-parent-1")
        .await
        .expect("subagent_transcript");
    assert!(fetched.has_rich_log);
    assert!(fetched
        .entries
        .iter()
        .any(|e| e.kind == SubagentTranscriptEntryKind::Error && e.title == "Bash failed"));
    assert!(fetched
        .entries
        .iter()
        .any(|e| e.kind == SubagentTranscriptEntryKind::Message
            && e.detail.as_deref() == Some("Found auth issue.")));

    observer.shutdown();
}

#[tokio::test]
async fn claude_observer_correlates_concurrent_agents_by_hint_and_prompt_with_cwd_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let session_id = "sess-multi";
    let subagents_dir = projects_root
        .join("-some-symlinked-cwd")
        .join(session_id)
        .join("subagents");

    write_jsonl(
        &subagents_dir.join("agent-aaa111.jsonl"),
        &[json!({
            "type": "user",
            "sessionId": session_id,
            "message": {"role": "user", "content": "Audit database queries"}
        })],
    );
    write_jsonl(
        &subagents_dir.join("agent-bbb222.jsonl"),
        &[json!({
            "type": "user",
            "sessionId": session_id,
            "message": {"role": "user", "content": "Review API routes"}
        })],
    );

    let observer = ClaudeSubagentObserver::unattached(projects_root);
    // bind with cwd = None so fallback directory scan must locate -some-symlinked-cwd
    observer.bind_thread_session("t-m", session_id, None);
    observer.register_subagent("t-m", snap("sa-db", "DB"));
    observer.note_subagent_prompt("t-m", "sa-db", "Audit database queries");
    observer.register_subagent("t-m", snap("sa-api", "API"));
    observer.ingest_tool_output("t-m", "sa-api", "agentId: bbb222");

    let db_tx = observer
        .subagent_transcript("t-m", "sa-db")
        .await
        .expect("db transcript");
    assert_eq!(
        db_tx.entries[0].detail.as_deref(),
        Some("Audit database queries")
    );
    let api_tx = observer
        .subagent_transcript("t-m", "sa-api")
        .await
        .expect("api transcript");
    assert_eq!(api_tx.entries[0].detail.as_deref(), Some("Review API routes"));

    observer.shutdown();
}

#[test]
fn watcher_fix_emits_transcript_on_unchanged_activity_and_handles_registration_race() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let parent_log = brain.join("p-race/.system_generated/logs/transcript.jsonl");
    let child_log = brain.join("c-race/.system_generated/logs/transcript.jsonl");

    write_jsonl(
        &parent_log,
        &[
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{
                    "name": "invoke_subagent",
                    "args": {"Role": "RaceWorker", "TypeName": "research"}
                }]
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "DONE",
                "content": "Created the following subagent:\n{\"conversationId\":\"c-race\"}"
            }),
        ],
    );
    write_jsonl(
        &child_log,
        &[json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{"name": "read_file", "args": {"Path": "/repo/a.rs"}}]
        })],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let watcher = SubagentWatcher::new(
        brain,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
    );

    // Register subagent outside tokio runtime -> polling_active must reset to false!
    watcher.register_subagent("t-sync", snap("sa-sync", "Sync"));
    assert!(!watcher.state.lock().unwrap().polling_active);

    // Bind session & poll BEFORE registering "sa-race" (simulates discovery race)
    watcher.bind_thread_session("t-race", "p-race", None);
    watcher.poll_once();

    // Now register "sa-race" AFTER parent discovery line was already read
    watcher.register_subagent("t-race", snap("sa-race", "RaceWorker"));
    watcher.poll_once();
    assert!(
        watcher.is_confirmed_running("t-race", "sa-race"),
        "pending_discoveries must preserve child discovery across registration race"
    );

    // Append a line with identical activity ("read_file a.rs") -> SubagentTranscriptUpdated MUST still fire
    append_jsonl(
        &child_log,
        &json!({
            "step_index": 2,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "response": "Intermediate note",
            "tool_calls": [{"name": "read_file", "args": {"Path": "/repo/a.rs"}}]
        }),
    );
    let count_before = events.lock().unwrap().len();
    watcher.poll_once();
    let new_evs: Vec<TuiEngineEvent> = events.lock().unwrap()[count_before..].to_vec();
    assert!(
        new_evs.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentTranscriptUpdated { thread_id, subagent_id, has_rich_log: true, .. }
                if thread_id == "t-race" && subagent_id == "sa-race"
        )),
        "SubagentTranscriptUpdated must emit even when summary activity string is unchanged: {new_evs:?}"
    );
    watcher.shutdown();
}

#[test]
fn watcher_reconcile_parent_idle_works_on_multithread_tokio_runtime() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let child_log = brain.join("c-mt/.system_generated/logs/transcript.jsonl");
    write_jsonl(&child_log, &[json!({"step_index": 1, "thinking": "working"})]);

    let watcher = SubagentWatcher::with_quiet_threshold(
        brain,
        Arc::new(|_| {}),
        Duration::from_secs(60),
        Duration::from_millis(10),
    );
    watcher.register_subagent("t-mt", snap("sa-mt", "Worker"));
    watcher.ingest_tool_output(
        "t-mt",
        "sa-mt",
        "Created the following subagent:\n{\"conversationId\":\"c-mt\"}",
    );
    std::thread::sleep(Duration::from_millis(25));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio mt runtime");
    let w_clone = Arc::clone(&watcher);
    let reconciled = rt.block_on(async move {
        tokio::task::spawn(async move { w_clone.reconcile_parent_idle("t-mt", false) })
            .await
            .expect("join")
    });
    assert_eq!(reconciled.len(), 1);
    assert_eq!(reconciled[0].status, SubagentStatus::Failed);
    watcher.shutdown();
}

#[tokio::test]
async fn claude_observer_rejects_stale_files_defers_ambiguous_prompt_and_excludes_mismatched_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-h1";
    let encoded = encode_claude_project_dir(cwd);
    let session_id = "sess-h1";
    let subagents_dir = projects_root.join(&encoded).join(session_id).join("subagents");

    // 1. Stale file (mtime 10s before started_at_ms) must NOT link to Running candidate with no prompt
    let stale_file = subagents_dir.join("agent-stale01.jsonl");
    write_jsonl(
        &stale_file,
        &[json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": "old"}]}})],
    );
    let past_mt = SystemTime::now() - Duration::from_secs(10);
    fs::OpenOptions::new()
        .write(true)
        .open(&stale_file)
        .unwrap()
        .set_modified(past_mt)
        .unwrap();

    let observer = ClaudeSubagentObserver::unattached(projects_root.clone());
    observer.bind_thread_session("t-h1", session_id, Some(cwd));
    let mut fresh_snap = snap("sa-fresh", "Fresh");
    fresh_snap.started_at_ms = super::retention::now_epoch_ms();
    observer.register_subagent("t-h1", fresh_snap);
    observer.poll_once();
    assert!(!observer.has_linked_transcript("t-h1", "sa-fresh"));

    // 2. Ambiguous file with first_prompt=None must defer when prompt.is_some() or multiple candidates exist
    let _ = fs::remove_file(&stale_file);
    let deferred_file = subagents_dir.join("agent-defer01.jsonl");
    write_jsonl(
        &deferred_file,
        &[json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": "thinking first"}]}})],
    );
    observer.note_subagent_prompt("t-h1", "sa-fresh", "Target prompt");
    observer.poll_once();
    assert!(
        !observer.has_linked_transcript("t-h1", "sa-fresh"),
        "must defer linking when first_prompt is None and candidate has prompt"
    );

    // 3. Mismatched first_prompt must exclude candidate from fallback match
    append_jsonl(
        &deferred_file,
        &json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Completely unrelated task"}}),
    );
    observer.poll_once();
    assert!(
        !observer.has_linked_transcript("t-h1", "sa-fresh"),
        "non-matching prompt must exclude candidate from fallback"
    );

    // Matching hint still links cleanly
    observer.ingest_tool_output("t-h1", "sa-fresh", "agentId: defer01");
    observer.poll_once();
    assert!(observer.has_linked_transcript("t-h1", "sa-fresh"));
    observer.shutdown();
}

#[tokio::test]
async fn claude_observer_mark_terminal_drains_final_bytes_even_when_rich_log_already_true() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-h2";
    let encoded = encode_claude_project_dir(cwd);
    let session_id = "sess-h2";
    let agent_file = projects_root
        .join(&encoded)
        .join(session_id)
        .join("subagents")
        .join("agent-drain01.jsonl");
    write_jsonl(
        &agent_file,
        &[json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Drain me"}})],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let observer = ClaudeSubagentObserver::with_timings(
        projects_root,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
        Duration::from_secs(60),
        Duration::from_secs(60),
    );
    observer.bind_thread_session("t-h2", session_id, Some(cwd));
    observer.register_subagent("t-h2", snap("sa-drain", "Drainer"));
    observer.poll_once();
    assert!(observer.has_linked_transcript("t-h2", "sa-drain"));

    // Write final assistant line just before mark_terminal
    append_jsonl(
        &agent_file,
        &json!({
            "type": "assistant",
            "sessionId": session_id,
            "message": {"role": "assistant", "content": [{"type": "text", "text": "Final answer"}]}
        }),
    );
    observer.mark_terminal("t-h2", "sa-drain", SubagentStatus::Completed, None);

    // subagent_transcript must drain the tail bytes even though has_rich_log was already true
    let tx = observer
        .subagent_transcript("t-h2", "sa-drain")
        .await
        .expect("drained transcript");
    assert!(
        tx.entries
            .iter()
            .any(|e| e.detail.as_deref() == Some("Final answer")),
        "final bytes must be drained after mark_terminal: {:?}",
        tx.entries
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(events.lock().unwrap().iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentTranscriptUpdated { subagent_id, entries, .. }
            if subagent_id == "sa-drain" && entries.iter().any(|x| x.detail.as_deref() == Some("Final answer"))
    )));
    observer.shutdown();
}

#[tokio::test]
async fn claude_parser_handles_overflow_consecutive_tool_calls_noop_polls_and_cleanup() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-h4";
    let encoded = encode_claude_project_dir(cwd);
    let session_id = "sess-h4";
    let agent_file = projects_root
        .join(&encoded)
        .join(session_id)
        .join("subagents")
        .join("agent-h4.jsonl");

    let long_chunk = "x".repeat(super::retention::MAX_LAYER1_ENTRY_CHARS);
    write_jsonl(
        &agent_file,
        &[
            // Error precedes user prompt (M10: must not duplicate Prompt)
            json!({"type": "error", "sessionId": session_id, "error": "transient warn"}),
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Run checks"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": long_chunk}]}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": "Second block preserved"}]}}),
            // Two identical consecutive ToolCalls must NOT be deduplicated
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "tu-a", "name": "Bash", "input": {"command": "ls"}}]}}),
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tu-a", "content": "ok"}]}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "tu-b", "name": "Bash", "input": {"command": "ls"}}]}}),
        ],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let observer = ClaudeSubagentObserver::with_timings(
        projects_root,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
        Duration::from_secs(60),
        Duration::from_secs(60),
    );
    observer.bind_thread_session("t-h4", session_id, Some(cwd));
    observer.register_subagent("t-h4", snap("sa-h4", "H4"));
    observer.note_subagent_prompt("t-h4", "sa-h4", "Run checks");
    observer.poll_once();

    let tx = observer.subagent_transcript("t-h4", "sa-h4").await.unwrap();
    assert_eq!(
        tx.entries.iter().filter(|e| e.title == "Prompt").count(),
        1,
        "M10: Prompt must not duplicate when Error precedes user record"
    );
    assert!(tx
        .entries
        .iter()
        .any(|e| e.detail.as_deref() == Some("Second block preserved")));
    assert_eq!(
        tx.entries
            .iter()
            .filter(|e| e.kind == SubagentTranscriptEntryKind::ToolCall && e.title == "Bash")
            .count(),
        2,
        "consecutive identical ToolCalls must both be preserved"
    );

    // Duplicate Status line must NOT bump transcript_seq or emit SubagentTranscriptUpdated
    let ev_count_before = events.lock().unwrap().len();
    append_jsonl(
        &agent_file,
        &json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Run checks"}}),
    );
    // Append a line with no parseable entries (meta line)
    append_jsonl(
        &agent_file,
        &json!({"type": "user", "isMeta": true, "sessionId": session_id, "message": {"role": "user", "content": "ignored"}}),
    );
    observer.poll_once();
    // Wait: user message "Run checks" after ToolCall IS appended because last entry wasn't Status("Prompt").
    // Now append an identical Status/meta-only line:
    let ev_count_mid = events.lock().unwrap().len();
    append_jsonl(
        &agent_file,
        &json!({"type": "user", "isMeta": true, "sessionId": session_id, "message": {"role": "user", "content": "ignored 2"}}),
    );
    observer.poll_once();
    let tx_after: Vec<_> = events.lock().unwrap()[ev_count_mid..]
        .iter()
        .filter(|e| matches!(e, TuiEngineEvent::SubagentTranscriptUpdated { .. }))
        .cloned()
        .collect();
    assert!(
        tx_after.is_empty(),
        "unchanged poll must not emit SubagentTranscriptUpdated: {tx_after:?}"
    );
    assert!(ev_count_mid >= ev_count_before);

    observer.clear_thread_subagents("t-h4");
    observer.shutdown();
}

#[tokio::test]
async fn claude_observer_reconcile_parent_idle_respects_disk_mtime_in_mt_runtime() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-m8";
    let encoded = encode_claude_project_dir(cwd);
    let session_id = "sess-m8";
    let agent_file = projects_root
        .join(&encoded)
        .join(session_id)
        .join("subagents")
        .join("agent-m8.jsonl");
    write_jsonl(
        &agent_file,
        &[json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Active on disk"}})],
    );

    let observer = ClaudeSubagentObserver::with_timings(
        projects_root,
        Arc::new(|_| {}),
        Duration::from_secs(60),
        Duration::from_millis(20),
    );
    observer.bind_thread_session("t-m8", session_id, Some(cwd));
    observer.register_subagent("t-m8", snap("sa-m8", "ActiveDisk"));
    observer.poll_once();

    std::thread::sleep(Duration::from_millis(35));
    // Touch disk file so mtime is fresh while in-memory last_activity_at is > 20ms old
    append_jsonl(
        &agent_file,
        &json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": "still working"}]}}),
    );

    let reconciled = observer.reconcile_parent_idle("t-m8", false);
    assert!(
        reconciled.is_empty(),
        "fresh disk mtime must prevent premature stale reconciliation: {reconciled:?}"
    );
    observer.shutdown();
}

#[test]
fn watcher_has_linked_transcript_and_fast_ingest_tool_output() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let child_log = brain.join("c-fast/.system_generated/logs/transcript.jsonl");
    write_jsonl(
        &child_log,
        &[json!({"step_index": 1, "response": "fast result"})],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let watcher = SubagentWatcher::new(
        brain,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
    );

    let mut completed_snap = snap("sa-fast", "Fast");
    completed_snap.status = SubagentStatus::Completed;
    watcher.register_subagent("t-fast", completed_snap);
    assert!(!watcher.has_linked_transcript("t-fast", "sa-fast"));

    watcher.ingest_tool_output(
        "t-fast",
        "sa-fast",
        "Created the following subagent:\n{\"conversationId\":\"c-fast\"}",
    );
    assert!(
        watcher.has_linked_transcript("t-fast", "sa-fast"),
        "has_linked_transcript must become true once rich log entries are emitted"
    );
    let evs = events.lock().unwrap();
    assert!(evs.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentTranscriptUpdated {
            subagent_id,
            replace: true,
            has_rich_log: true,
            entries,
            ..
        } if subagent_id == "sa-fast" && entries.iter().any(|x| x.detail.as_deref() == Some("fast result"))
    )));
    watcher.shutdown();
}

#[tokio::test]
async fn claude_observer_detects_end_turn_and_result_terminal_states_and_quiet_final_text() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-term";
    let encoded = encode_claude_project_dir(cwd);
    let session_id = "sess-term";
    let subagents_dir = projects_root.join(&encoded).join(session_id).join("subagents");

    let file_end = subagents_dir.join("agent-end1.jsonl");
    write_jsonl(
        &file_end,
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Task end_turn"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "t1", "name": "Read", "input": {}}]}}),
        ],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let observer = ClaudeSubagentObserver::with_timings(
        projects_root,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
        Duration::from_secs(60),
        Duration::from_millis(50),
    );
    observer.bind_thread_session("t-term", session_id, Some(cwd));
    observer.register_subagent("t-term", snap("sa-end", "EndTurn"));
    observer.note_subagent_prompt("t-term", "sa-end", "Task end_turn");
    observer.poll_once();
    assert_eq!(
        observer.subagent_status("t-term", "sa-end"),
        Some(SubagentStatus::Running),
        "tool_use must stay Running"
    );
    assert!(observer.is_confirmed_running("t-term", "sa-end"));

    append_jsonl(
        &file_end,
        &json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "ok"}]}}),
    );
    append_jsonl(
        &file_end,
        &json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": "All done."}]}}),
    );
    observer.poll_once();
    assert_eq!(
        observer.subagent_status("t-term", "sa-end"),
        Some(SubagentStatus::Completed)
    );
    assert!(!observer.is_confirmed_running("t-term", "sa-end"));
    let listed = observer.list_subagents("t-term");
    let end_snap = listed.iter().find(|s| s.id == "sa-end").unwrap();
    assert_eq!(end_snap.activity.as_deref(), Some("done"));
    assert!(end_snap.completed_at_ms.is_some());

    // type == "result" (success & error)
    let file_res = subagents_dir.join("agent-res1.jsonl");
    write_jsonl(
        &file_res,
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Task result"}}),
            json!({"type": "result", "sessionId": session_id, "is_error": false, "result": "ok"}),
        ],
    );
    observer.register_subagent("t-term", snap("sa-res", "ResultOk"));
    observer.note_subagent_prompt("t-term", "sa-res", "Task result");
    observer.poll_once();
    assert_eq!(
        observer.subagent_status("t-term", "sa-res"),
        Some(SubagentStatus::Completed)
    );

    let file_err = subagents_dir.join("agent-err1.jsonl");
    write_jsonl(
        &file_err,
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Task err"}}),
            json!({"type": "result", "sessionId": session_id, "is_error": true, "result": "boom"}),
        ],
    );
    observer.register_subagent("t-term", snap("sa-err", "ResultErr"));
    observer.note_subagent_prompt("t-term", "sa-err", "Task err");
    observer.poll_once();
    assert_eq!(
        observer.subagent_status("t-term", "sa-err"),
        Some(SubagentStatus::Failed)
    );

    // Quiet fallback with final text (no stop_reason) reconciles to Completed("done")
    // while quiet tool_use reconciles to Failed("stale · parent idle")
    let file_quiet_text = subagents_dir.join("agent-qtext.jsonl");
    write_jsonl(
        &file_quiet_text,
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Quiet text"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "text", "text": "Summary ready"}]}}),
        ],
    );
    let file_quiet_tool = subagents_dir.join("agent-qtool.jsonl");
    write_jsonl(
        &file_quiet_tool,
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Quiet tool"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "tu-q", "name": "Bash", "input": {}}]}}),
        ],
    );
    observer.register_subagent("t-term", snap("sa-qtext", "QuietText"));
    observer.note_subagent_prompt("t-term", "sa-qtext", "Quiet text");
    observer.register_subagent("t-term", snap("sa-qtool", "QuietTool"));
    observer.note_subagent_prompt("t-term", "sa-qtool", "Quiet tool");
    observer.poll_once();

    std::thread::sleep(Duration::from_millis(70));
    assert!(!observer.is_confirmed_running("t-term", "sa-qtool"));

    let reconciled = observer.reconcile_parent_idle("t-term", false);
    let qtext_snap = reconciled.iter().find(|s| s.id == "sa-qtext").unwrap();
    assert_eq!(qtext_snap.status, SubagentStatus::Completed);
    assert_eq!(qtext_snap.activity.as_deref(), Some("done"));
    assert!(qtext_snap.completed_at_ms.is_some());

    let qtool_snap = reconciled.iter().find(|s| s.id == "sa-qtool").unwrap();
    assert_eq!(qtool_snap.status, SubagentStatus::Failed);
    assert_eq!(qtool_snap.activity.as_deref(), Some("stale · parent idle"));
    assert!(qtool_snap.completed_at_ms.is_some());

    observer.shutdown();
}

#[tokio::test]
async fn claude_observer_prune_evict_and_dismiss_clean_up_entries_and_maps() {
    let temp = tempfile::tempdir().expect("tempdir");
    let projects_root = temp.path().join("projects");
    let cwd = "/tmp/repo-clean";
    let encoded = encode_claude_project_dir(cwd);
    let session_id = "sess-clean";
    let subagents_dir = projects_root.join(&encoded).join(session_id).join("subagents");

    write_jsonl(
        &subagents_dir.join("agent-c1.jsonl"),
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "One"}}),
            json!({"type": "result", "sessionId": session_id, "is_error": false}),
        ],
    );
    write_jsonl(
        &subagents_dir.join("agent-c2.jsonl"),
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Two"}}),
            json!({"type": "assistant", "sessionId": session_id, "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "tu-2", "name": "Bash", "input": {}}]}}),
        ],
    );

    let observer = ClaudeSubagentObserver::with_timings(
        projects_root,
        Arc::new(|_| {}),
        Duration::from_secs(60),
        Duration::from_millis(15),
    );
    observer.bind_thread_session("t-c", session_id, Some(cwd));
    observer.register_subagent("t-c", snap("sa-done", "Done"));
    observer.note_subagent_prompt("t-c", "sa-done", "One");
    observer.register_subagent("t-c", snap("sa-stale", "Stale"));
    observer.note_subagent_prompt("t-c", "sa-stale", "Two");
    observer.poll_once();

    assert_eq!(observer.debug_map_counts(), (2, 2));
    assert!(observer.dismiss_subagent("t-c", "sa-done"));
    assert_eq!(observer.debug_map_counts(), (1, 1));

    // Reconcile sa-stale as stale failed, then register sa-run and test eviction
    std::thread::sleep(Duration::from_millis(25));
    let _ = observer.reconcile_parent_idle("t-c", false);

    observer.register_subagent("t-c", snap("sa-run", "Run"));
    assert!(!observer.dismiss_subagent("t-c", "sa-run"));
    observer.register_subagent("t-c", snap("sa-done2", "Done2"));
    observer.mark_terminal("t-c", "sa-done2", SubagentStatus::Completed, None);
    std::thread::sleep(Duration::from_millis(25));

    let evicted_stale =
        observer.evict_expired_terminal_subagents(Duration::from_secs(60), Duration::from_millis(10));
    assert_eq!(evicted_stale, vec![("t-c".to_string(), "sa-stale".to_string())]);
    assert_eq!(observer.debug_map_counts(), (0, 0));

    let pruned = observer.prune_terminal_subagents("t-c");
    assert_eq!(pruned, vec!["sa-done2".to_string()]);
    assert_eq!(observer.subagent_status("t-c", "sa-run"), Some(SubagentStatus::Running));

    observer.mark_terminal("t-c", "sa-run", SubagentStatus::Completed, None);
    assert_eq!(observer.dismiss_terminal_subagents("t-c"), vec!["sa-run".to_string()]);
    assert!(observer.list_subagents("t-c").is_empty());
    observer.shutdown();
}
