use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use grein_core::port::dto::{SubagentSnapshot, SubagentStatus, TuiEngineEvent};
use serde_json::{json, Value};

use super::{shorten_model_name, NoopSubagentObserver, SubagentObserverPort, SubagentWatcher};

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

#[test]
fn missing_brain_root_no_ops_gracefully() {
    let temp = tempfile::tempdir().expect("tempdir");
    let missing = temp.path().join("does-not-exist");
    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let watcher = SubagentWatcher::with_timings(
        missing,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
        Duration::from_millis(50),
        Duration::from_millis(20),
    );

    watcher.register_subagent(
        "t-1",
        SubagentSnapshot {
            id: "tc-1".to_string(),
            role: "Codebase Researcher".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("running".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1000,
            completed_at_ms: None,
        },
    );
    watcher.poll_once();
    assert!(!watcher.is_confirmed_running("t-1", "tc-1"));
    assert!(events.lock().unwrap().is_empty());
    watcher.shutdown();
}

#[test]
fn model_name_shortening_handles_common_variants() {
    assert_eq!(shorten_model_name("gemini-2.5-pro"), "gemini-2.5-pro");
    assert_eq!(
        shorten_model_name("models/gemini-2.5-pro-preview-06-05"),
        "gemini-2.5-pro"
    );
    assert_eq!(
        shorten_model_name("claude-3-7-sonnet-20250219"),
        "claude-3-7-sonnet"
    );
    assert_eq!(
        shorten_model_name("claude-sonnet-4-5@20250929"),
        "claude-sonnet-4-5"
    );
}

#[tokio::test]
async fn extracts_model_live_activity_and_parent_sender_completion() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let parent_id = "parent-conv-1";
    let child_id = "child-conv-99";
    let parent_log = brain
        .join(parent_id)
        .join(".system_generated/logs/transcript.jsonl");
    let child_log = brain
        .join(child_id)
        .join(".system_generated/logs/transcript.jsonl");

    write_jsonl(
        &parent_log,
        &[
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{
                    "name": "invoke_subagent",
                    "args": {"Role": "Database Auditor", "TypeName": "research"}
                }]
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "DONE",
                "content": format!("Created the following subagent:\n{{\"conversationId\":\"{child_id}\"}}")
            }),
        ],
    );

    write_jsonl(
        &child_log,
        &[json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "model": "models/gemini-2.5-pro-preview-05-06",
            "thinking": "Inspecting schema files",
            "tool_calls": [{
                "name": "read_file",
                "args": {"Path": "/repo/crates/grein-core/src/storage/sqlite.rs"}
            }]
        })],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let watcher = SubagentWatcher::with_timings(
        brain.clone(),
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
        Duration::from_millis(50),
        Duration::from_millis(40),
    );

    watcher.register_subagent(
        "t-main",
        SubagentSnapshot {
            id: "tc-sub-1".to_string(),
            role: "Database Auditor".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("running".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1000,
            completed_at_ms: None,
        },
    );

    watcher.poll_once();
    assert!(watcher.is_confirmed_running("t-main", "tc-sub-1"));

    {
        let evs = events.lock().unwrap();
        assert!(evs.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentUpdated { thread_id, subagent }
                if thread_id == "t-main"
                    && subagent.id == "tc-sub-1"
                    && subagent.model.as_deref() == Some("gemini-2.5-pro")
                    && subagent.activity.as_deref() == Some("read_file sqlite.rs")
                    && subagent.status == SubagentStatus::Running
        )));
    }

    // Parent receives wakeup [Message] sender=<child_id> -> marks Completed and retains entry.
    append_jsonl(
        &parent_log,
        &json!({
            "step_index": 3,
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "content": format!("[Message] timestamp=2026-11-22T10:30:00Z sender={child_id} priority=HIGH content=Audit complete")
        }),
    );

    watcher.poll_once();
    assert!(!watcher.is_confirmed_running("t-main", "tc-sub-1"));
    {
        let evs = events.lock().unwrap();
        assert!(evs.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentUpdated { subagent, .. }
                if subagent.id == "tc-sub-1" && subagent.status == SubagentStatus::Completed
        )));
    }

    tokio::time::sleep(Duration::from_millis(120)).await;
    {
        let evs = events.lock().unwrap();
        assert!(
            !evs.iter().any(|e| matches!(
                e,
                TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
                    if thread_id == "t-main" && subagent_id == "tc-sub-1"
            )),
            "completed subagent should be retained instead of auto-evicted"
        );
    }
    let retained = watcher.list_subagents("t-main");
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].id, "tc-sub-1");
    assert_eq!(retained[0].status, SubagentStatus::Completed);
    watcher.shutdown();
}

#[tokio::test]
async fn detects_child_terminal_completion_and_stops_polling_when_empty() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let child_id = "child-direct-42";
    let child_log = brain
        .join(child_id)
        .join(".system_generated/logs/transcript.jsonl");

    write_jsonl(
        &child_log,
        &[json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "model": "claude-sonnet-4-5@20250929",
            "thinking": "Analyzing logs"
        })],
    );

    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let watcher = SubagentWatcher::with_timings(
        brain.clone(),
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
        Duration::from_millis(30),
        Duration::from_millis(30),
    );

    watcher.register_subagent(
        "t-1",
        SubagentSnapshot {
            id: "tc-2".to_string(),
            role: "Log Analyzer".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("running".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1000,
            completed_at_ms: None,
        },
    );
    watcher.ingest_tool_output(
        "t-1",
        "tc-2",
        &format!("Created the following subagent:\n{{\"conversationId\":\"{child_id}\"}}"),
    );

    tokio::time::sleep(Duration::from_millis(90)).await;
    assert!(watcher.is_confirmed_running("t-1", "tc-2"));

    append_jsonl(
        &child_log,
        &json!({
            "step_index": 2,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "model": "claude-sonnet-4-5@20250929",
            "response": "All logs look healthy.",
            "tool_calls": []
        }),
    );

    tokio::time::sleep(Duration::from_millis(160)).await;
    let evs = events.lock().unwrap().clone();
    assert!(evs.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentUpdated { subagent, .. }
            if subagent.id == "tc-2"
                && subagent.model.as_deref() == Some("claude-sonnet-4-5")
                && subagent.status == SubagentStatus::Completed
    )));
    assert!(
        !evs.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentRemoved { subagent_id, .. } if subagent_id == "tc-2"
        )),
        "completed subagent should remain retained"
    );
    assert_eq!(watcher.list_subagents("t-1").len(), 1);
    // Polling task should automatically stop once no subagents are running.
    assert!(!watcher.state.lock().unwrap().polling_active);
}

#[test]
fn noop_subagent_observer_implements_port_safely() {
    let observer: Arc<dyn SubagentObserverPort> = Arc::new(NoopSubagentObserver::new());
    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    observer.attach_emitter(Arc::new(move |ev| events_cb.lock().unwrap().push(ev)));
    observer.register_subagent(
        "t-1",
        SubagentSnapshot {
            id: "s-1".to_string(),
            role: "Helper".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: None,
            status: SubagentStatus::Running,
            started_at_ms: 1,
            completed_at_ms: None,
        },
    );
    observer.ingest_tool_output("t-1", "s-1", "output");
    observer.update_activity_if_unlinked("t-1", "s-1", "step");
    assert!(!observer.is_confirmed_running("t-1", "s-1"));
    observer.mark_terminal("t-1", "s-1", SubagentStatus::Completed, None);
    observer.clear_thread("t-1");
    observer.shutdown();
    assert!(events.lock().unwrap().is_empty());
}

#[test]
fn bounded_per_thread_retention_keeps_running_first_then_newest_50() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let events = Arc::new(Mutex::new(Vec::<TuiEngineEvent>::new()));
    let events_cb = Arc::clone(&events);
    let watcher = SubagentWatcher::new(
        brain,
        Arc::new(move |ev| events_cb.lock().unwrap().push(ev)),
    );

    // Register 55 completed subagents with increasing started_at_ms
    for i in 0..55_u64 {
        let id = format!("sa-done-{i:02}");
        watcher.register_subagent(
            "t-retain",
            SubagentSnapshot {
                id: id.clone(),
                role: format!("Worker {i}"),
                agent_type: "research".to_string(),
                model: None,
                activity: Some("running".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 1000 + i,
                completed_at_ms: None,
            },
        );
        watcher.mark_terminal("t-retain", &id, SubagentStatus::Completed, None);
    }
    // Register 2 active Running subagents
    for i in 0..2_u64 {
        watcher.register_subagent(
            "t-retain",
            SubagentSnapshot {
                id: format!("sa-run-{i}"),
                role: "Active".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: Some("working".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 500 + i,
                completed_at_ms: None,
            },
        );
    }

    let list = watcher.list_subagents("t-retain");
    assert_eq!(list.len(), 50);
    assert_eq!(list[0].id, "sa-run-1");
    assert_eq!(list[1].id, "sa-run-0");
    assert_eq!(list[2].id, "sa-done-54");
    assert_eq!(list[49].id, "sa-done-07");
    assert!(!list
        .iter()
        .any(|s| s.id == "sa-done-00" || s.id == "sa-done-06"));

    let all = watcher.list_all_subagents();
    assert_eq!(all.get("t-retain").map(Vec::len), Some(50));

    let removed_count = events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, TuiEngineEvent::SubagentRemoved { thread_id, .. } if thread_id == "t-retain"))
        .count();
    assert_eq!(removed_count, 7);
    watcher.shutdown();
}

#[test]
fn guard_4_reconcile_parent_idle_respects_quiet_threshold_and_force_cancel() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let fresh_log = brain.join("c-fresh/.system_generated/logs/transcript.jsonl");
    let stale_log = brain.join("c-stale/.system_generated/logs/transcript.jsonl");
    write_jsonl(&fresh_log, &[json!({"step_index": 1, "thinking": "fresh"})]);
    write_jsonl(&stale_log, &[json!({"step_index": 1, "thinking": "stale"})]);

    let watcher = SubagentWatcher::with_quiet_threshold(
        brain,
        Arc::new(|_| {}),
        Duration::from_secs(60),
        Duration::from_secs(60),
    );
    for (id, cid) in [("sa-fresh", "c-fresh"), ("sa-stale", "c-stale")] {
        watcher.register_subagent(
            "t-g4",
            SubagentSnapshot {
                id: id.to_string(),
                role: "Worker".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: Some("running".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 1000,
                completed_at_ms: None,
            },
        );
        watcher.ingest_tool_output(
            "t-g4",
            id,
            &format!("Created the following subagent:\n{{\"conversationId\":\"{cid}\"}}"),
        );
    }
    watcher.register_subagent(
        "t-g4",
        SubagentSnapshot {
            id: "sa-unlinked".to_string(),
            role: "Unlinked".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("running".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1001,
            completed_at_ms: None,
        },
    );

    // Backdate entries and stale_log past the 60s quiet threshold while keeping fresh_log recent.
    let stale_time = std::time::SystemTime::now() - Duration::from_secs(120);
    {
        let mut guard = watcher.state.lock().unwrap();
        for entry in guard.entries.values_mut() {
            entry.last_activity_at = stale_time;
        }
    }
    fs::OpenOptions::new()
        .write(true)
        .open(&stale_log)
        .expect("open stale_log")
        .set_modified(stale_time)
        .expect("backdate stale_log");
    append_jsonl(
        &fresh_log,
        &json!({"step_index": 2, "thinking": "still alive"}),
    );

    let reconciled = watcher.reconcile_parent_idle("t-g4", false);
    assert_eq!(reconciled.len(), 2);
    for snap in &reconciled {
        assert_eq!(snap.status, SubagentStatus::Failed);
        assert_eq!(snap.activity.as_deref(), Some("stale · parent idle"));
    }
    assert_eq!(
        watcher.subagent_status("t-g4", "sa-fresh"),
        Some(SubagentStatus::Running)
    );

    // Force cancel immediately reconciles remaining Running subagent
    let cancelled = watcher.reconcile_parent_idle("t-g4", true);
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0].id, "sa-fresh");
    assert_eq!(cancelled[0].status, SubagentStatus::Failed);
    assert_eq!(cancelled[0].activity.as_deref(), Some("cancelled"));
    watcher.shutdown();
}

#[tokio::test]
async fn guard_5_transcript_caps_truncation_and_synthesized_fallback() {
    use grein_core::port::dto::SubagentTranscriptEntryKind;

    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let watcher = SubagentWatcher::unattached(brain.clone());

    assert!(watcher
        .subagent_transcript("t-g5", "missing")
        .await
        .is_none());

    // 1. Unlinked fallback -> has_rich_log: false with Status entry
    watcher.register_subagent(
        "t-g5",
        SubagentSnapshot {
            id: "sa-unlinked".to_string(),
            role: "Fallback Worker".to_string(),
            agent_type: "research".to_string(),
            model: Some("claude-sonnet-4-5".to_string()),
            activity: Some("searching".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 1234,
            completed_at_ms: None,
        },
    );
    let fallback = watcher
        .subagent_transcript("t-g5", "sa-unlinked")
        .await
        .expect("fallback snapshot");
    assert!(!fallback.has_rich_log);
    assert!(!fallback.truncated);
    assert_eq!(fallback.entries.len(), 1);
    assert_eq!(
        fallback.entries[0].kind,
        SubagentTranscriptEntryKind::Status
    );
    let status_detail = fallback.entries[0].detail.as_deref().unwrap();
    assert!(status_detail.contains("running"));
    assert!(status_detail.contains("claude-sonnet-4-5"));
    assert!(status_detail.contains("searching"));

    // 2. > 200 entries + detail truncation (16 lines / 1200 chars)
    let child_200 = brain.join("c-200/.system_generated/logs/transcript.jsonl");
    let mut lines = Vec::new();
    let many_lines = (1..=30)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let long_chars = "z".repeat(1500);
    for i in 0..220_u64 {
        if i == 218 {
            lines.push(json!({
                "step_index": i,
                "thinking": many_lines,
                "timestamp_ms": 2000 + i
            }));
        } else if i == 219 {
            lines.push(json!({
                "step_index": i,
                "type": "FINAL_RESPONSE",
                "response": long_chars,
                "timestamp_ms": 2000 + i
            }));
        } else {
            lines.push(json!({
                "step_index": i,
                "tool_calls": [{"name": "read_file", "args": {"Path": format!("file_{i}.rs")}}],
                "timestamp_ms": 2000 + i
            }));
        }
    }
    write_jsonl(&child_200, &lines);
    watcher.register_subagent(
        "t-g5",
        SubagentSnapshot {
            id: "sa-200".to_string(),
            role: "Rich 200".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: None,
            status: SubagentStatus::Completed,
            started_at_ms: 2000,
            completed_at_ms: None,
        },
    );
    watcher.ingest_tool_output(
        "t-g5",
        "sa-200",
        "Created the following subagent:\n{\"conversationId\":\"c-200\"}",
    );
    let snap_200 = watcher
        .subagent_transcript("t-g5", "sa-200")
        .await
        .expect("200 cap snapshot");
    assert!(snap_200.has_rich_log);
    assert!(snap_200.truncated);
    assert_eq!(snap_200.entries.len(), 200);
    let thought_entry = &snap_200.entries[198];
    assert_eq!(thought_entry.kind, SubagentTranscriptEntryKind::Thought);
    let thought_detail = thought_entry.detail.as_deref().unwrap();
    assert!(thought_detail.lines().count() <= 17); // 16 lines + trailing ellipsis line
    assert!(!thought_detail.contains("line-17"));
    let final_entry = &snap_200.entries[199];
    assert_eq!(final_entry.kind, SubagentTranscriptEntryKind::Message);
    assert!(final_entry.detail.as_deref().unwrap().chars().count() <= 1200);

    // 3. > 256 KiB tail window
    let child_big = brain.join("c-big/.system_generated/logs/transcript.jsonl");
    fs::create_dir_all(child_big.parent().unwrap()).unwrap();
    let pad_payload = "p".repeat(4000);
    let mut big_body = String::new();
    big_body
        .push_str(&json!({"step_index": 0, "response": "EARLY_MARKER_SHOULD_DROP"}).to_string());
    big_body.push('\n');
    for i in 1..80_u64 {
        big_body.push_str(&json!({"step_index": i, "thinking": pad_payload}).to_string());
        big_body.push('\n');
    }
    big_body.push_str(
        &json!({"step_index": 999, "type": "ERROR", "error": "TAIL_MARKER_PRESENT"}).to_string(),
    );
    big_body.push('\n');
    assert!(big_body.len() > 260 * 1024);
    fs::write(&child_big, big_body).unwrap();

    watcher.register_subagent(
        "t-g5",
        SubagentSnapshot {
            id: "sa-big".to_string(),
            role: "Big".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: None,
            status: SubagentStatus::Failed,
            started_at_ms: 3000,
            completed_at_ms: None,
        },
    );
    watcher.ingest_tool_output(
        "t-g5",
        "sa-big",
        "Created the following subagent:\n{\"conversationId\":\"c-big\"}",
    );
    let snap_big = watcher
        .subagent_transcript("t-g5", "sa-big")
        .await
        .expect("big tail snapshot");
    assert!(snap_big.has_rich_log);
    assert!(snap_big.truncated);
    assert!(!snap_big.entries.iter().any(|e| {
        e.detail
            .as_deref()
            .is_some_and(|d| d.contains("EARLY_MARKER_SHOULD_DROP"))
    }));
    assert!(snap_big.entries.iter().any(|e| {
        e.kind == SubagentTranscriptEntryKind::Error
            && e.detail
                .as_deref()
                .is_some_and(|d| d.contains("TAIL_MARKER_PRESENT"))
    }));

    watcher.shutdown();
}

#[test]
fn layer1_store_prune_evict_dismiss_and_sync_terminal_lifecycle() {
    use super::retention::{
        is_stale_failed_snapshot, is_terminal_expired, now_epoch_ms, Layer1SubagentStore,
    };

    let mut store = Layer1SubagentStore::default();
    let run_snap = SubagentSnapshot {
        id: "sa-run".to_string(),
        role: "Runner".to_string(),
        agent_type: "research".to_string(),
        model: None,
        activity: Some("working".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 1000,
        completed_at_ms: None,
    };
    let done_snap = SubagentSnapshot {
        id: "sa-done".to_string(),
        role: "Done".to_string(),
        agent_type: "research".to_string(),
        model: None,
        activity: Some("done".to_string()),
        status: SubagentStatus::Completed,
        started_at_ms: 1000,
        completed_at_ms: None,
    };
    let stale_snap = SubagentSnapshot {
        id: "sa-stale".to_string(),
        role: "Stale".to_string(),
        agent_type: "research".to_string(),
        model: None,
        activity: Some("stale · parent idle".to_string()),
        status: SubagentStatus::Failed,
        started_at_ms: 1000,
        completed_at_ms: None,
    };
    assert!(is_stale_failed_snapshot(&stale_snap));
    assert!(!is_stale_failed_snapshot(&done_snap));
    assert!(!is_terminal_expired(
        &run_snap,
        None,
        now_epoch_ms() + 1_000_000,
        Duration::ZERO,
        Duration::ZERO
    ));

    store.upsert("t-1", run_snap.clone());
    store.upsert("t-1", done_snap.clone());
    store.upsert("t-1", stale_snap.clone());
    let done_tx = store.synthesize_transcript("t-1", "sa-done").unwrap();
    assert!(done_tx.completed_at_ms.is_some());

    assert!(!store.dismiss_subagent("t-1", "sa-run"));
    assert!(store.dismiss_subagent("t-1", "sa-done"));

    std::thread::sleep(Duration::from_millis(25));
    let mut done2 = done_snap.clone();
    done2.id = "sa-done2".to_string();
    store.upsert("t-1", done2);

    // Sync running subagent to terminal via observer snapshot
    let mut synced = run_snap.clone();
    synced.status = SubagentStatus::Completed;
    synced.activity = Some("done".to_string());
    synced.completed_at_ms = Some(now_epoch_ms());
    store.sync_terminal_from_observer("t-1", &synced);
    assert_eq!(
        store.subagent_status("t-1", "sa-run"),
        Some(SubagentStatus::Completed)
    );

    // Stale expired (10ms) evicted while done2 / synced (< 60s) preserved
    let evicted =
        store.evict_expired_terminal_subagents(Duration::from_secs(60), Duration::from_millis(10));
    assert_eq!(evicted, vec![("t-1".to_string(), "sa-stale".to_string())]);

    let pruned = store.prune_terminal_subagents("t-1");
    assert_eq!(pruned.len(), 2);
    assert!(store.list_all().is_empty());

    store.upsert("t-2", done_snap);
    assert_eq!(
        store.prune_terminal_subagents("t-2"),
        vec!["sa-done".to_string()]
    );
}

#[test]
fn watcher_prune_evict_dismiss_and_confirmed_running_staleness() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let child_log = brain.join("c-live/.system_generated/logs/transcript.jsonl");
    write_jsonl(&child_log, &[json!({"step_index": 1, "thinking": "live"})]);

    let watcher = SubagentWatcher::with_quiet_threshold(
        brain,
        Arc::new(|_| {}),
        Duration::from_secs(60),
        Duration::from_millis(50),
    );
    let snap = |id: &str| SubagentSnapshot {
        id: id.to_string(),
        role: "Worker".to_string(),
        agent_type: "research".to_string(),
        model: None,
        activity: Some("running".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 1000,
        completed_at_ms: None,
    };
    watcher.register_subagent("t-w", snap("sa-live"));
    watcher.ingest_tool_output(
        "t-w",
        "sa-live",
        "Created the following subagent:\n{\"conversationId\":\"c-live\"}",
    );
    assert!(watcher.is_confirmed_running("t-w", "sa-live"));
    std::thread::sleep(Duration::from_millis(70));
    assert!(
        !watcher.is_confirmed_running("t-w", "sa-live"),
        "quiet subagent past threshold must not report confirmed running"
    );

    watcher.mark_terminal("t-w", "sa-live", SubagentStatus::Completed, None);
    let list = watcher.list_subagents("t-w");
    assert!(list[0].completed_at_ms.is_some());
    assert!(watcher.dismiss_subagent("t-w", "sa-live"));
    {
        let guard = watcher.state.lock().unwrap();
        assert!(guard.child_to_subagent.is_empty());
        assert!(guard.child_cursors.is_empty());
    }

    watcher.register_subagent("t-w", snap("sa-stale"));
    std::thread::sleep(Duration::from_millis(65));
    let reconciled = watcher.reconcile_parent_idle("t-w", false);
    assert!(reconciled.iter().any(|s| s.id == "sa-stale"));

    std::thread::sleep(Duration::from_millis(25));
    let evicted = watcher
        .evict_expired_terminal_subagents(Duration::from_secs(60), Duration::from_millis(10));
    assert!(evicted.iter().any(|(t, id)| t == "t-w" && id == "sa-stale"));

    watcher.register_subagent("t-w", snap("sa-run"));
    assert!(!watcher.dismiss_subagent("t-w", "sa-run"));
    watcher.mark_terminal("t-w", "sa-run", SubagentStatus::Completed, None);
    assert_eq!(
        watcher.dismiss_terminal_subagents("t-w"),
        vec!["sa-run".to_string()]
    );
    assert!(watcher.list_subagents("t-w").is_empty());
    watcher.shutdown();
}
