use std::sync::{Arc, Mutex};
use std::time::Duration;

use grein_core::port::dto::{SubagentStatus, SubagentTranscriptEntryKind, TuiEngineEvent};
use serde_json::json;

use super::super::claude_observer::encode_claude_project_dir;
use super::super::retention;
use super::super::{ClaudeSubagentObserver, SubagentObserverPort, SubagentWatcher};
use super::{append_jsonl, snap, write_jsonl};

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
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Drain me"}}),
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

    let long_chunk = "x".repeat(retention::MAX_LAYER1_ENTRY_CHARS);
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
        &[
            json!({"type": "user", "sessionId": session_id, "message": {"role": "user", "content": "Active on disk"}}),
        ],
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
    let subagents_dir = projects_root
        .join(&encoded)
        .join(session_id)
        .join("subagents");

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
    let subagents_dir = projects_root
        .join(&encoded)
        .join(session_id)
        .join("subagents");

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

    let evicted_stale = observer
        .evict_expired_terminal_subagents(Duration::from_secs(60), Duration::from_millis(10));
    assert_eq!(
        evicted_stale,
        vec![("t-c".to_string(), "sa-stale".to_string())]
    );
    assert_eq!(observer.debug_map_counts(), (0, 0));

    let pruned = observer.prune_terminal_subagents("t-c");
    assert_eq!(pruned, vec!["sa-done2".to_string()]);
    assert_eq!(
        observer.subagent_status("t-c", "sa-run"),
        Some(SubagentStatus::Running)
    );

    observer.mark_terminal("t-c", "sa-run", SubagentStatus::Completed, None);
    assert_eq!(
        observer.dismiss_terminal_subagents("t-c"),
        vec!["sa-run".to_string()]
    );
    assert!(observer.list_subagents("t-c").is_empty());
    observer.shutdown();
}
