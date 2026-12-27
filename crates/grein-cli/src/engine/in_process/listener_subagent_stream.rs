use grein_core::port::dto::{
    SubagentSnapshot, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
};
use serde_json::Value;

use super::super::super::types::{now_epoch_ms, truncate_chars_with_ellipsis};
use super::ListenerToolContext;
use crate::subagent_watch::transcript::format_tool_args_detail;

pub(super) fn normalize_non_empty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(super) fn resolve_tool_name(name: &str, claude_tool_name: Option<&str>, title: &str) -> String {
    if !name.is_empty() {
        name.to_string()
    } else if let Some(cn) = normalize_non_empty(claude_tool_name) {
        cn
    } else if !title.is_empty() {
        title.to_string()
    } else {
        "tool".to_string()
    }
}

pub(super) fn format_child_activity(
    child_name: &str,
    summary: Option<&str>,
    is_failed: bool,
) -> String {
    let raw = match summary {
        Some(s) if s != child_name => format!("{child_name}: {s}"),
        _ if is_failed => format!("{child_name}: failed"),
        _ => child_name.to_string(),
    };
    truncate_chars_with_ellipsis(&raw, 80)
}

pub(super) fn is_failed_or_cancelled_tool_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "failed" | "error" | "cancelled" | "canceled" | "aborted"
    )
}

pub(super) fn failure_reason(output: &str) -> String {
    if output.trim().is_empty() {
        "failed".to_string()
    } else {
        output.trim().chars().take(60).collect()
    }
}

pub(super) fn extract_initial_prompt(args: &Value, title: &str) -> Option<String> {
    const PROMPT_KEYS: &[&str] = &[
        "Prompt",
        "prompt",
        "task",
        "instructions",
        "description",
        "Description",
    ];
    for key in PROMPT_KEYS {
        if let Some(s) = args.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    let trimmed_title = title.trim();
    if !trimmed_title.is_empty() && !matches!(trimmed_title, "Agent" | "Task" | "invoke_subagent") {
        return Some(trimmed_title.to_string());
    }
    None
}

fn non_empty_trimmed_owned(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn record_subagent_initial_prompt(
    ctx: &ListenerToolContext<'_>,
    snap: &SubagentSnapshot,
    effective_args: &Value,
    title: &str,
) {
    let Some(prompt) = extract_initial_prompt(effective_args, title) else {
        return;
    };
    ctx.runtime.record_layer1_initial_prompt(
        ctx.thread_id,
        &snap.id,
        &prompt,
        Some(snap.started_at_ms),
    );
    if ctx.observer.accepts_claude_subagents() {
        ctx.observer
            .note_subagent_prompt(ctx.thread_id, &snap.id, &prompt);
    }
}

pub(super) fn record_child_tool_call_entry(
    ctx: &ListenerToolContext<'_>,
    subagent_id: &str,
    child_name: &str,
    raw_input: Option<&Value>,
    args: &Value,
    summary: Option<&str>,
) {
    let detail_args = raw_input.filter(|v| !v.is_null()).unwrap_or(args);
    let detail = format_tool_args_detail(Some(detail_args))
        .or_else(|| summary.and_then(non_empty_trimmed_owned));
    ctx.runtime.append_layer1_transcript_entry(
        ctx.thread_id,
        subagent_id,
        SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: child_name.to_string(),
            detail,
            timestamp_ms: Some(now_epoch_ms()),
        },
    );
}

pub(super) fn record_child_tool_update_entry(
    ctx: &ListenerToolContext<'_>,
    subagent_id: &str,
    child_name: &str,
    output: &str,
    is_done: bool,
    is_failed: bool,
) {
    let detail = non_empty_trimmed_owned(output);
    if is_failed {
        ctx.runtime.append_layer1_transcript_entry(
            ctx.thread_id,
            subagent_id,
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Error,
                title: format!("{child_name} failed"),
                detail,
                timestamp_ms: Some(now_epoch_ms()),
            },
        );
    } else if detail.is_some() {
        let title = if is_done {
            format!("{child_name} result")
        } else {
            child_name.to_string()
        };
        ctx.runtime.append_layer1_transcript_entry(
            ctx.thread_id,
            subagent_id,
            SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title,
                detail,
                timestamp_ms: Some(now_epoch_ms()),
            },
        );
    }
}

pub(super) fn record_parent_tool_progress(
    ctx: &ListenerToolContext<'_>,
    subagent_id: &str,
    status: &str,
    output: &str,
) {
    let Some(detail) = non_empty_trimmed_owned(output) else {
        return;
    };
    let trimmed_status = status.trim();
    let title = if trimmed_status.is_empty() {
        "Progress".to_string()
    } else {
        trimmed_status.to_string()
    };
    ctx.runtime.append_layer1_transcript_entry(
        ctx.thread_id,
        subagent_id,
        SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title,
            detail: Some(detail),
            timestamp_ms: Some(now_epoch_ms()),
        },
    );
}

pub(super) fn record_parent_subagent_finish(
    ctx: &ListenerToolContext<'_>,
    subagent_id: &str,
    is_failed: bool,
    output: &str,
    keep_background: bool,
) {
    let detail = non_empty_trimmed_owned(output);
    let entry = if is_failed {
        SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Error,
            title: "Failed".to_string(),
            detail,
            timestamp_ms: Some(now_epoch_ms()),
        }
    } else if keep_background {
        SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: "Background".to_string(),
            detail: detail.or_else(|| Some("Running in background".to_string())),
            timestamp_ms: Some(now_epoch_ms()),
        }
    } else if let Some(out) = detail {
        SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Message,
            title: "Result".to_string(),
            detail: Some(out),
            timestamp_ms: Some(now_epoch_ms()),
        }
    } else {
        SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: "Completed".to_string(),
            detail: None,
            timestamp_ms: Some(now_epoch_ms()),
        }
    };
    ctx.runtime
        .append_layer1_transcript_entry(ctx.thread_id, subagent_id, entry);
}

pub(super) fn record_child_text_chunk(
    ctx: &ListenerToolContext<'_>,
    subagent_id: &str,
    kind: SubagentTranscriptEntryKind,
    title: &str,
    text: &str,
) {
    ctx.runtime.append_layer1_text_delta(
        ctx.thread_id,
        subagent_id,
        kind,
        title,
        text,
        Some(now_epoch_ms()),
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use grein_core::port::dto::{
        SubagentSnapshot, SubagentStatus, SubagentTranscriptEntryKind, TuiEngineEvent,
    };
    use serde_json::json;

    use super::super::super::{EngineDependencies, InProcessEngine};
    use super::super::{
        ListenerToolContext, ListenerToolTracker, ToolCallInput, ToolCallUpdateInput,
    };
    use crate::subagent_watch::retention::{
        Layer1SubagentStore, MAX_LAYER1_ENTRY_CHARS, MAX_LAYER1_TRANSCRIPT_ENTRIES,
    };
    use crate::subagent_watch::{NoopSubagentObserver, SubagentObserverPort};

    #[test]
    fn layer1_store_ring_buffer_caps_at_500_and_coalesces_deltas_with_char_cap() {
        let mut store = Layer1SubagentStore::default();
        store.upsert(
            "t-1",
            SubagentSnapshot {
                id: "sa-1".into(),
                role: "Worker".into(),
                agent_type: "Explore".into(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 100,
                completed_at_ms: None,
            },
        );
        let u0 = store
            .record_initial_prompt("t-1", "sa-1", "Inspect crate", Some(100))
            .expect("prompt update");
        assert_eq!(u0.seq, 1);
        assert!(!u0.replace);

        let u1 = store
            .append_text_delta(
                "t-1",
                "sa-1",
                SubagentTranscriptEntryKind::Thought,
                "Thought",
                "First ",
                Some(101),
            )
            .expect("thought 1");
        assert_eq!(u1.seq, 2);
        assert!(!u1.replace);

        let u2 = store
            .append_text_delta(
                "t-1",
                "sa-1",
                SubagentTranscriptEntryKind::Thought,
                "Thought",
                "second",
                Some(102),
            )
            .expect("thought 2 coalesced");
        assert_eq!(u2.seq, 3);
        assert!(
            !u2.replace,
            "coalesced delta must emit incremental replace=false"
        );
        assert_eq!(u2.entries.len(), 1);
        assert_eq!(u2.entries[0].detail.as_deref(), Some("second"));

        let mid_snap = store
            .synthesize_transcript("t-1", "sa-1")
            .expect("mid snap");
        assert_eq!(mid_snap.entries[1].detail.as_deref(), Some("First second"));

        // Per-entry length cap + overflow starts a new entry instead of dropping
        let big = "a".repeat(MAX_LAYER1_ENTRY_CHARS + 200);
        let u3 = store
            .append_text_delta(
                "t-1",
                "sa-1",
                SubagentTranscriptEntryKind::Message,
                "Message",
                &big,
                Some(103),
            )
            .expect("capped message");
        assert!(!u3.replace);
        assert_eq!(
            u3.entries[0].detail.as_ref().unwrap().chars().count(),
            MAX_LAYER1_ENTRY_CHARS
        );
        assert!(u3.entries[0].detail.as_ref().unwrap().ends_with('…'));
        let u4 = store
            .append_text_delta(
                "t-1",
                "sa-1",
                SubagentTranscriptEntryKind::Message,
                "Message",
                "extra",
                Some(104),
            )
            .expect("overflow must start new entry instead of returning None");
        assert!(!u4.replace);
        assert_eq!(u4.entries.len(), 1);
        assert_eq!(u4.entries[0].detail.as_deref(), Some("extra"));

        // Near-capacity overflow (cur + delta > MAX_LAYER1_ENTRY_CHARS) also splits cleanly
        let near = "b".repeat(MAX_LAYER1_ENTRY_CHARS - 5);
        store
            .append_text_delta(
                "t-1",
                "sa-1",
                SubagentTranscriptEntryKind::Thought,
                "Thought",
                &near,
                Some(105),
            )
            .expect("near cap");
        let u5 = store
            .append_text_delta(
                "t-1",
                "sa-1",
                SubagentTranscriptEntryKind::Thought,
                "Thought",
                "tail-overflow",
                Some(106),
            )
            .expect("near cap overflow starts new entry");
        assert!(!u5.replace);
        assert_eq!(u5.entries[0].detail.as_deref(), Some("tail-overflow"));

        // Ring buffer truncation at 500 entries
        for i in 0..510 {
            store.append_entry(
                "t-1",
                "sa-1",
                grein_core::port::dto::SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::ToolCall,
                    title: format!("Tool-{i}"),
                    detail: None,
                    timestamp_ms: Some(200 + i as u64),
                },
            );
        }
        let snap = store
            .synthesize_transcript("t-1", "sa-1")
            .expect("synthesized");
        assert!(snap.has_rich_log);
        assert!(snap.truncated);
        assert_eq!(snap.entries.len(), MAX_LAYER1_TRANSCRIPT_ENTRIES);
        assert_eq!(snap.entries.last().unwrap().title, "Tool-509");
    }

    #[tokio::test]
    async fn tracker_captures_prompt_child_chunks_tools_progress_and_completion() {
        let temp = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(grein_core::storage::sqlite::SqliteStorage::in_memory().unwrap());
        let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
        deps.subagent_observer = Arc::new(NoopSubagentObserver::new());
        let engine = InProcessEngine::with_dependencies(deps).expect("engine");
        let mut rx = engine.subscribe_tui_events();
        let observer = NoopSubagentObserver::new();

        let mut tracker = ListenerToolTracker::new();
        let ctx = ListenerToolContext {
            runtime: &engine.runtime,
            observer: &observer,
            thread_id: "t-stream",
            session_id: "s-stream",
            solicited_in_flight: true,
            solicited_turn_seq: 1,
            wakeup_seq: 0,
        };

        tracker.handle_tool_call(
            &ctx,
            ToolCallInput {
                tool_call_id: "sa-1".into(),
                name: "Agent".into(),
                title: "Agent".into(),
                args: json!({"prompt": "Analyze config", "subagent_type": "Explore"}),
                claude_tool_name: Some("Agent".into()),
                raw_input: None,
                parent_tool_use_id: None,
            },
        );
        tracker.handle_child_thought_chunk(&ctx, "sa-1", "Reading ");
        tracker.handle_child_thought_chunk(&ctx, "sa-1", "files");
        tracker.handle_child_stream_chunk(&ctx, "sa-1", "Found ");
        tracker.handle_child_stream_chunk(&ctx, "sa-1", "2 configs");
        tracker.handle_tool_call(
            &ctx,
            ToolCallInput {
                tool_call_id: "child-tc-1".into(),
                name: "Read".into(),
                title: "Read".into(),
                args: json!({"file_path": "Cargo.toml"}),
                claude_tool_name: Some("Read".into()),
                raw_input: None,
                parent_tool_use_id: Some("sa-1".into()),
            },
        );
        tracker.handle_tool_call_update(
            &ctx,
            ToolCallUpdateInput {
                tool_call_id: "child-tc-1".into(),
                name: "Read".into(),
                title: None,
                status: "completed".into(),
                output: "[workspace]".into(),
                claude_tool_name: Some("Read".into()),
                raw_input: None,
                parent_tool_use_id: Some("sa-1".into()),
            },
        );
        tracker.handle_tool_call_update(
            &ctx,
            ToolCallUpdateInput {
                tool_call_id: "sa-1".into(),
                name: "Agent".into(),
                title: None,
                status: "in_progress".into(),
                output: "Halfway done".into(),
                claude_tool_name: Some("Agent".into()),
                raw_input: None,
                parent_tool_use_id: None,
            },
        );
        tracker.handle_tool_call_update(
            &ctx,
            ToolCallUpdateInput {
                tool_call_id: "sa-1".into(),
                name: "Agent".into(),
                title: None,
                status: "completed".into(),
                output: "All configs valid".into(),
                claude_tool_name: Some("Agent".into()),
                raw_input: None,
                parent_tool_use_id: None,
            },
        );

        let mut tx_events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let TuiEngineEvent::SubagentTranscriptUpdated {
                thread_id,
                subagent_id,
                seq,
                entries,
                replace,
                has_rich_log,
            } = ev
            {
                tx_events.push((thread_id, subagent_id, seq, entries, replace, has_rich_log));
            }
        }
        assert!(
            tx_events.len() >= 7,
            "expected streamed events: {tx_events:?}"
        );
        for window in tx_events.windows(2) {
            assert!(window[1].2 > window[0].2, "seq must be strictly monotonic");
        }

        let snap = engine
            .runtime
            .subagent_transcript("t-stream", "sa-1")
            .await
            .expect("transcript snapshot");
        assert!(snap.has_rich_log);
        assert_eq!(snap.entries[0].title, "Prompt");
        assert_eq!(snap.entries[0].detail.as_deref(), Some("Analyze config"));
        assert_eq!(snap.entries[1].kind, SubagentTranscriptEntryKind::Thought);
        assert_eq!(snap.entries[1].detail.as_deref(), Some("Reading files"));
        assert_eq!(snap.entries[2].kind, SubagentTranscriptEntryKind::Message);
        assert_eq!(snap.entries[2].detail.as_deref(), Some("Found 2 configs"));
        assert!(snap
            .entries
            .iter()
            .any(|e| e.kind == SubagentTranscriptEntryKind::ToolCall && e.title == "Read"));
        assert!(snap
            .entries
            .iter()
            .any(|e| e.kind == SubagentTranscriptEntryKind::ToolCall && e.title == "Read result"));
        assert!(snap
            .entries
            .iter()
            .any(|e| e.kind == SubagentTranscriptEntryKind::Status
                && e.detail.as_deref() == Some("Halfway done")));
        assert!(snap
            .entries
            .iter()
            .any(|e| e.kind == SubagentTranscriptEntryKind::Message && e.title == "Result"));
    }

    #[tokio::test]
    async fn zombie_reconciled_subagent_is_not_resurrected_and_non_empty_pid_never_misattributes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(grein_core::storage::sqlite::SqliteStorage::in_memory().unwrap());
        let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
        deps.subagent_observer = Arc::new(NoopSubagentObserver::new());
        let engine = InProcessEngine::with_dependencies(deps).expect("engine");
        let observer = NoopSubagentObserver::new();
        let mut tracker = ListenerToolTracker::new();
        let ctx = ListenerToolContext {
            runtime: &engine.runtime,
            observer: &observer,
            thread_id: "t-zombie",
            session_id: "s-zombie",
            solicited_in_flight: true,
            solicited_turn_seq: 1,
            wakeup_seq: 0,
        };

        tracker.handle_tool_call(
            &ctx,
            ToolCallInput {
                tool_call_id: "sa-bg".into(),
                name: "Agent".into(),
                title: "BG".into(),
                args: json!({"prompt": "Run background", "run_in_background": true}),
                claude_tool_name: Some("Agent".into()),
                raw_input: None,
                parent_tool_use_id: None,
            },
        );
        tracker.handle_tool_call_update(
            &ctx,
            ToolCallUpdateInput {
                tool_call_id: "sa-bg".into(),
                name: "Agent".into(),
                title: None,
                status: "completed".into(),
                output: "backgrounded".into(),
                claude_tool_name: Some("Agent".into()),
                raw_input: None,
                parent_tool_use_id: None,
            },
        );

        // Reconcile parent idle -> marks sa-bg Failed in Layer 1 outside tracker
        engine.runtime.reconcile_parent_idle("t-zombie", true);
        assert_eq!(
            engine.runtime.layer1_subagent_status("t-zombie", "sa-bg"),
            Some(SubagentStatus::Failed)
        );

        // Late child chunk + activity must NOT resurrect sa-bg back to Running
        tracker.handle_child_stream_chunk(&ctx, "sa-bg", "late text");
        tracker.handle_tool_call(
            &ctx,
            ToolCallInput {
                tool_call_id: "tc-late".into(),
                name: "Read".into(),
                title: "Read".into(),
                args: json!({"file_path": "a.rs"}),
                claude_tool_name: Some("Read".into()),
                raw_input: None,
                parent_tool_use_id: Some("sa-bg".into()),
            },
        );
        assert_eq!(
            engine.runtime.layer1_subagent_status("t-zombie", "sa-bg"),
            Some(SubagentStatus::Failed)
        );

        // Register one unrelated active subagent; finished subagent pid ("sa-bg") must NOT misattribute to it
        tracker.handle_tool_call(
            &ctx,
            ToolCallInput {
                tool_call_id: "sa-other".into(),
                name: "Agent".into(),
                title: "Other".into(),
                args: json!({"prompt": "Other task"}),
                claude_tool_name: Some("Agent".into()),
                raw_input: None,
                parent_tool_use_id: None,
            },
        );
        tracker.handle_child_stream_chunk(&ctx, "sa-bg", "must not leak");
        let other_snap = engine
            .runtime
            .subagent_transcript("t-zombie", "sa-other")
            .await
            .expect("other snap");
        assert!(
            !other_snap.entries.iter().any(|e| e
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("must not leak"))),
            "finished subagent pid must not fall back to unrelated single active subagent"
        );
    }

    #[test]
    fn finalize_eligible_subagents_preserves_confirmed_running_background_claude_agent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let projects_root = temp.path().join("projects");
        let cwd = "/tmp/repo-m9";
        let encoded = crate::subagent_watch::claude_observer::encode_claude_project_dir(cwd);
        let agent_file = projects_root
            .join(encoded)
            .join("sess-m9")
            .join("subagents")
            .join("agent-bg99.jsonl");
        std::fs::create_dir_all(agent_file.parent().unwrap()).unwrap();
        std::fs::write(
            &agent_file,
            format!(
                "{}\n",
                json!({
                    "type": "user",
                    "sessionId": "sess-m9",
                    "message": {"role": "user", "content": "Watch logs"}
                })
            ),
        )
        .unwrap();

        let observer = crate::subagent_watch::ClaudeSubagentObserver::unattached(projects_root);
        observer.bind_thread_session("t-m9", "sess-m9", Some(cwd));

        let storage = Arc::new(grein_core::storage::sqlite::SqliteStorage::in_memory().unwrap());
        let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
        deps.subagent_observer = observer.clone();
        let engine = InProcessEngine::with_dependencies(deps).expect("engine");

        let mut tracker = ListenerToolTracker::new();
        let ctx = ListenerToolContext {
            runtime: &engine.runtime,
            observer: observer.as_ref(),
            thread_id: "t-m9",
            session_id: "sess-m9",
            solicited_in_flight: true,
            solicited_turn_seq: 1,
            wakeup_seq: 0,
        };
        tracker.handle_tool_call(
            &ctx,
            ToolCallInput {
                tool_call_id: "sa-bg-claude".into(),
                name: "Agent".into(),
                title: "BG Claude".into(),
                args: json!({"prompt": "Watch logs", "run_in_background": true}),
                claude_tool_name: Some("Agent".into()),
                raw_input: None,
                parent_tool_use_id: None,
            },
        );
        tracker.handle_tool_call_update(
            &ctx,
            ToolCallUpdateInput {
                tool_call_id: "sa-bg-claude".into(),
                name: "Agent".into(),
                title: None,
                status: "completed".into(),
                output: "agentId: bg99".into(),
                claude_tool_name: Some("Agent".into()),
                raw_input: None,
                parent_tool_use_id: None,
            },
        );

        // Next unrelated turn boundary: observer confirms bg99 is actively linked & running
        tracker.finalize_eligible_subagents(
            &engine.runtime,
            observer.as_ref(),
            "t-m9",
            2,
            0,
            false,
        );
        assert_eq!(
            observer.subagent_status("t-m9", "sa-bg-claude"),
            Some(SubagentStatus::Running),
            "confirmed running background ClaudeAgent must NOT be force-completed"
        );
        observer.shutdown();
    }
}
