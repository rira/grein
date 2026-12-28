use super::*;

#[test]
fn pty_cell_compact_json_serializes_blank_to_empty_object_and_roundtrips() {
    let blank = PtyCell::default();
    let blank_json = serde_json::to_string(&blank).expect("serialize blank cell");
    assert_eq!(blank_json, "{}");
    let blank_decoded: PtyCell = serde_json::from_str(&blank_json).expect("decode {}");
    assert_eq!(blank_decoded, blank);

    let legacy_json = r#"{"contents":"","fg":"Default","bg":"Default","bold":false,"italic":false,"underline":false,"inverse":false,"is_wide_continuation":false}"#;
    let legacy_decoded: PtyCell = serde_json::from_str(legacy_json).expect("decode legacy");
    assert_eq!(legacy_decoded, blank);

    let styled = PtyCell {
        contents: "🦀".to_string(),
        fg: PtyColor::Rgb(255, 128, 0),
        bg: PtyColor::Indexed(17),
        bold: true,
        italic: true,
        underline: true,
        inverse: true,
        is_wide_continuation: false,
    };
    let styled_json = serde_json::to_string(&styled).expect("serialize styled");
    assert!(!styled_json.contains("is_wide_continuation"));
    let styled_decoded: PtyCell = serde_json::from_str(&styled_json).expect("decode styled");
    assert_eq!(styled_decoded, styled);

    let wide_cont = PtyCell {
        contents: String::new(),
        is_wide_continuation: true,
        ..PtyCell::default()
    };
    let cont_json = serde_json::to_string(&wide_cont).expect("serialize wide cont");
    assert_eq!(cont_json, r#"{"is_wide_continuation":true}"#);
    let cont_decoded: PtyCell = serde_json::from_str(&cont_json).expect("decode wide cont");
    assert_eq!(cont_decoded, wide_cont);
}

#[test]
fn pty_screen_snapshot_compact_serialization_preserves_grid_invariants() {
    let mut cells = vec![vec![PtyCell::default(); 80]; 24];
    cells[0][0] = PtyCell {
        contents: "$".to_string(),
        fg: PtyColor::Indexed(2),
        bold: true,
        ..PtyCell::default()
    };
    cells[0][1] = PtyCell {
        contents: " ".to_string(),
        ..PtyCell::default()
    };
    let snap = PtyScreenSnapshot {
        rows: 24,
        cols: 80,
        cells,
        cursor_row: 0,
        cursor_col: 2,
        ..PtyScreenSnapshot::default()
    };
    let json = serde_json::to_string(&snap).expect("serialize snapshot");
    assert!(
        json.len() < 10_000,
        "expected compact snapshot JSON < 10KB, got {} bytes",
        json.len()
    );
    let decoded: PtyScreenSnapshot = serde_json::from_str(&json).expect("decode snapshot");
    assert_eq!(decoded, snap);
    assert_eq!(decoded.cells.len(), 24);
    assert!(decoded.cells.iter().all(|row| row.len() == 80));
}

#[test]
fn v0120_diff_stats_and_thread_merged_serde_backwards_compat() {
    let legacy_meta: ThreadMeta = serde_json::from_str(
        r#"{"thread_id":"t-1","parent_thread_id":null,"inherited_turn_count":0}"#,
    )
    .expect("decode legacy ThreadMeta");
    assert_eq!(legacy_meta.git_added, 0);
    assert_eq!(legacy_meta.git_deleted, 0);

    let legacy_wt: WorktreeEntry = serde_json::from_str(
        r#"{"repo_root":"/r","repo_name":"r","path":"/r","branch":"main","head_short":null,"is_primary":true,"is_detached":false,"is_grein_managed":false,"dirty_count":1,"attached_thread_ids":[]}"#,
    )
    .expect("decode legacy WorktreeEntry");
    assert_eq!(legacy_wt.added_lines, 0);
    assert_eq!(legacy_wt.deleted_lines, 0);

    let legacy_merged: EngineStreamEvent = serde_json::from_str(
        r#"{"ThreadMerged":{"thread_id":"t-2","target_thread_id":"t-1","summary":"done"}}"#,
    )
    .expect("decode legacy ThreadMerged");
    assert_eq!(
        legacy_merged,
        EngineStreamEvent::ThreadMerged {
            thread_id: "t-2".to_string(),
            target_thread_id: "t-1".to_string(),
            summary: "done".to_string(),
            source_title: None,
            git_branch: None,
            diff_stats: None,
        }
    );
    let legacy_merged_json = serde_json::to_string(&legacy_merged).expect("encode");
    assert!(!legacy_merged_json.contains("source_title"));
    assert!(!legacy_merged_json.contains("git_branch"));
    assert!(!legacy_merged_json.contains("diff_stats"));

    let enriched = EngineStreamEvent::ThreadMerged {
        thread_id: "t-2".to_string(),
        target_thread_id: "t-1".to_string(),
        summary: "done".to_string(),
        source_title: Some("feat-auth".to_string()),
        git_branch: Some("feat/auth".to_string()),
        diff_stats: Some((15, 3)),
    };
    let encoded = serde_json::to_string(&enriched).expect("encode enriched");
    let decoded: EngineStreamEvent = serde_json::from_str(&encoded).expect("decode enriched");
    assert_eq!(decoded, enriched);
}

#[test]
fn turn_queue_dtos_and_events_serde_roundtrip_and_compat() {
    let legacy_hydrated: HydratedThread = serde_json::from_str(
        r#"{"id":"t-1","title":"Main","turns":[{"id":"n-1","role":"user","content":"hi"}]}"#,
    )
    .expect("decode legacy HydratedThread");
    assert!(legacy_hydrated.queued_turns.is_empty());
    assert!(!legacy_hydrated.queue_paused);
    assert_eq!(legacy_hydrated.active_user_node_id, None);
    let legacy_json =
        serde_json::to_string(&legacy_hydrated).expect("encode legacy HydratedThread");
    assert!(!legacy_json.contains("active_user_node_id"));

    let summary = QueuedTurnSummary {
        queue_id: "q-1".to_string(),
        content: "follow up".to_string(),
        attachment_count: 2,
        created_at_ms: 1_700_000_000_000,
    };
    let summary_decoded: QueuedTurnSummary =
        serde_json::from_str(&serde_json::to_string(&summary).unwrap()).unwrap();
    assert_eq!(summary_decoded, summary);

    let enqueue_res = EnqueueTurnResult {
        queue_id: "q-1".to_string(),
        started: false,
    };
    let enqueue_decoded: EnqueueTurnResult =
        serde_json::from_str(&serde_json::to_string(&enqueue_res).unwrap()).unwrap();
    assert_eq!(enqueue_decoded, enqueue_res);

    let removed = RemovedQueuedTurn {
        queue_id: "q-1".to_string(),
        content: "follow up".to_string(),
        attachments: vec![ImageAttachment {
            mime_type: "image/png".to_string(),
            data_base64: "AAAA".to_string(),
            label: Some("shot.png".to_string()),
        }],
    };
    let removed_decoded: RemovedQueuedTurn =
        serde_json::from_str(&serde_json::to_string(&removed).unwrap()).unwrap();
    assert_eq!(removed_decoded, removed);

    let user_started = EngineStreamEvent::UserTurnStarted {
        thread_id: "t-1".to_string(),
        queue_id: Some("q-1".to_string()),
        user_node_id: "u-1".to_string(),
        content: "hello".to_string(),
        attachment_count: 1,
    };
    let user_started_decoded: EngineStreamEvent =
        serde_json::from_str(&serde_json::to_string(&user_started).unwrap()).unwrap();
    assert_eq!(user_started_decoded, user_started);

    let queue_updated = EngineStreamEvent::TurnQueueUpdated {
        thread_id: "t-1".to_string(),
        queued: vec![summary],
        paused: true,
    };
    let queue_updated_decoded: EngineStreamEvent =
        serde_json::from_str(&serde_json::to_string(&queue_updated).unwrap()).unwrap();
    assert_eq!(queue_updated_decoded, queue_updated);

    let transcript_updated = EngineStreamEvent::ThreadTranscriptUpdated {
        thread_id: "t-1".to_string(),
        turns: vec![HydratedTurn {
            id: "n-1".to_string(),
            role: "user".to_string(),
            content: "hi".to_string(),
        }],
    };
    let transcript_updated_decoded: EngineStreamEvent =
        serde_json::from_str(&serde_json::to_string(&transcript_updated).unwrap()).unwrap();
    assert_eq!(transcript_updated_decoded, transcript_updated);
}

#[test]
fn turn_cancelled_event_serde_roundtrip_and_compat() {
    let full = EngineStreamEvent::TurnCancelled {
        thread_id: "t-1".to_string(),
        stop_reason: Some("cancelled".to_string()),
        billed_tokens: Some(420),
    };
    let full_json = serde_json::to_string(&full).expect("encode full TurnCancelled");
    let full_decoded: EngineStreamEvent =
        serde_json::from_str(&full_json).expect("decode full TurnCancelled");
    assert_eq!(full_decoded, full);

    let minimal = EngineStreamEvent::TurnCancelled {
        thread_id: "t-2".to_string(),
        stop_reason: None,
        billed_tokens: None,
    };
    let min_json = serde_json::to_string(&minimal).expect("encode minimal TurnCancelled");
    assert!(!min_json.contains("stop_reason"));
    assert!(!min_json.contains("billed_tokens"));
    let legacy_decoded: EngineStreamEvent =
        serde_json::from_str(r#"{"TurnCancelled":{"thread_id":"t-2"}}"#)
            .expect("decode minimal TurnCancelled");
    assert_eq!(legacy_decoded, minimal);
}

#[test]
fn worktree_diff_stat_and_event_serde_roundtrip() {
    let minimal: WorktreeDiffStat =
        serde_json::from_str(r#"{"thread_id":"t-1"}"#).expect("decode minimal WorktreeDiffStat");
    assert_eq!(
        minimal,
        WorktreeDiffStat {
            thread_id: "t-1".to_string(),
            branch: None,
            files_changed: 0,
            insertions: 0,
            deletions: 0,
            dirty: false,
        }
    );
    let min_json = serde_json::to_string(&minimal).expect("encode minimal WorktreeDiffStat");
    assert!(!min_json.contains("branch"));

    let full = WorktreeDiffStat {
        thread_id: "t-2".to_string(),
        branch: Some("feat/diff".to_string()),
        files_changed: 3,
        insertions: 42,
        deletions: 7,
        dirty: true,
    };
    let full_json = serde_json::to_string(&full).expect("encode full WorktreeDiffStat");
    let full_decoded: WorktreeDiffStat =
        serde_json::from_str(&full_json).expect("decode full WorktreeDiffStat");
    assert_eq!(full_decoded, full);

    let event = EngineStreamEvent::WorktreeDiffStatsUpdated {
        stats: vec![full, minimal],
    };
    let event_json = serde_json::to_string(&event).expect("encode WorktreeDiffStatsUpdated");
    let event_decoded: EngineStreamEvent =
        serde_json::from_str(&event_json).expect("decode WorktreeDiffStatsUpdated");
    assert_eq!(event_decoded, event);
}

#[test]
fn activity_thread_id_excludes_subagent_and_span_poller_events() {
    let excluded = [
        EngineStreamEvent::SubagentUpdated {
            thread_id: "t-1".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-1".to_string(),
                role: "Worker".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 1,
                completed_at_ms: None,
            },
        },
        EngineStreamEvent::SubagentTranscriptUpdated {
            thread_id: "t-1".to_string(),
            subagent_id: "sa-1".to_string(),
            seq: 1,
            entries: Vec::new(),
            replace: false,
            has_rich_log: false,
        },
        EngineStreamEvent::ExecutionSpanUpdated {
            thread_id: "t-1".to_string(),
            span: Box::new(ExecutionSpan {
                schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
                trace_id: "tr-1".to_string(),
                span_id: "sp-1".to_string(),
                parent_span_id: None,
                thread_id: "t-1".to_string(),
                kind: SpanKind::Turn,
                name: "turn".to_string(),
                phase: SpanPhase::Running,
                started_at_ms: 1,
                ended_at_ms: None,
                input_tokens: None,
                output_tokens: None,
                summary: None,
                detail: None,
                file_paths: Vec::new(),
                exit_code: None,
                error: None,
            }),
        },
    ];
    for ev in &excluded {
        assert_eq!(
            ev.activity_thread_id(),
            None,
            "poller event must not mask parent stall detection: {ev:?}"
        );
    }

    assert_eq!(
        EngineStreamEvent::StreamChunk {
            thread_id: "t-1".to_string(),
            content: "ok".to_string(),
        }
        .activity_thread_id(),
        Some("t-1")
    );
}
