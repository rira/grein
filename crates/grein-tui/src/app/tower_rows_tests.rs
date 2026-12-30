use super::*;

fn make_thread(id: &str, title: &str) -> ThreadItem {
    ThreadItem {
        id: id.to_string(),
        title: title.to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        ..ThreadMeta::default()
    }
}

#[test]
fn format_compact_tokens_formats_ranges() {
    assert_eq!(format_compact_tokens(0), "-");
    assert_eq!(format_compact_tokens(950), "950");
    assert_eq!(format_compact_tokens(11_800), "11.8k");
    assert_eq!(format_compact_tokens(1_250_000), "1.25M");
}

#[test]
fn collect_group_descendants_handles_nested_groups_and_cycles() {
    let mut meta = HashMap::new();
    meta.insert(
        "g1".to_string(),
        make_meta("g1", Some("a_cycle"), ThreadKind::Group),
    );
    meta.insert(
        "g2".to_string(),
        make_meta("g2", Some("g1"), ThreadKind::Group),
    );
    meta.insert(
        "a1".to_string(),
        make_meta("a1", Some("g1"), ThreadKind::Agent),
    );
    meta.insert(
        "a2".to_string(),
        make_meta("a2", Some("g2"), ThreadKind::Agent),
    );
    meta.insert(
        "t1".to_string(),
        make_meta("t1", Some("a2"), ThreadKind::Terminal),
    );
    meta.insert(
        "a_cycle".to_string(),
        make_meta("a_cycle", Some("t1"), ThreadKind::Agent),
    );
    meta.insert(
        "outside".to_string(),
        make_meta("outside", None, ThreadKind::Agent),
    );

    let descendants = collect_group_descendants(&meta, "g1");
    let expected: HashSet<String> = ["a1", "a2", "t1", "a_cycle"]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(descendants, expected);
    assert!(!descendants.contains("g1"));
    assert!(!descendants.contains("g2"));
    assert!(!descendants.contains("outside"));
}

#[test]
fn build_tower_snapshot_sorts_by_urgency_and_tie_breakers() {
    let threads = vec![
        make_thread("t-idle-clean", "Alpha"),
        make_thread("t-idle-dirty", "Beta"),
        make_thread("t-idle-active", "Zeta"),
        make_thread("t-queued", "Gamma"),
        make_thread("t-active", "Delta"),
        make_thread("t-error", "Epsilon"),
        make_thread("t-perm", "Theta"),
        make_thread("t-group", "Group Node"),
    ];

    let mut meta = HashMap::new();
    meta.insert(
        "t-group".to_string(),
        make_meta("t-group", None, ThreadKind::Group),
    );
    let mut dirty_meta = make_meta("t-idle-dirty", None, ThreadKind::Agent);
    dirty_meta.git_dirty = 3;
    meta.insert("t-idle-dirty".to_string(), dirty_meta);

    let statuses = BTreeMap::new();
    let mut live_phases = HashMap::new();
    live_phases.insert("t-error".to_string(), LiveThreadPhase::Error);
    live_phases.insert(
        "t-active".to_string(),
        LiveThreadPhase::RunningTools {
            primary_name: "bash".to_string(),
            summary: None,
            extra_count: 0,
            live_status: None,
            elapsed_s: 4,
        },
    );

    let mut pending = HashMap::new();
    pending.insert(
        "t-perm".to_string(),
        TowerPendingPermissionPreview {
            request_id: "req-1".to_string(),
            tool_name: Some("bash".to_string()),
            command_preview: "cargo test".to_string(),
            option_count: 3,
        },
    );

    let mut queued = HashMap::new();
    queued.insert("t-queued".to_string(), 2);

    let subagents = HashMap::new();
    let queue_paused = HashSet::new();
    let billed = HashMap::new();
    let context = HashMap::new();
    let agent_meta = HashMap::new();
    let pinned = HashSet::new();
    let unread = HashSet::new();
    let profile_overrides = HashMap::new();

    let input = TowerProjectionInput {
        threads: &threads,
        thread_meta: &meta,
        thread_statuses: &statuses,
        live_phases: &live_phases,
        thread_subagents: &subagents,
        thread_queued_turns: &queued,
        thread_queue_paused: &queue_paused,
        thread_billed_tokens: &billed,
        thread_context_usage: &context,
        thread_agent_meta: &agent_meta,
        pending_permissions: &pending,
        pinned_threads: &pinned,
        active_thread_id: "t-idle-active",
        unread_attention_or_dirty: &unread,
        profile_overrides: &profile_overrides,
        inbox_items: &[],
    };

    let snapshot = build_tower_snapshot(&input, &TowerScope::Workspace, TowerFilter::All);
    let ordered_ids: Vec<&str> = snapshot.rows.iter().map(|r| r.thread_id.as_str()).collect();
    assert_eq!(
        ordered_ids,
        vec![
            "t-perm",
            "t-error",
            "t-active",
            "t-queued",
            "t-idle-active",
            "t-idle-dirty",
            "t-idle-clean",
        ]
    );
    assert_eq!(snapshot.total_threads, 7);
    assert_eq!(snapshot.attention_count, 2);
    assert_eq!(snapshot.active_count, 1);
    assert_eq!(snapshot.idle_count, 4);
    assert_eq!(snapshot.queued_count, 2);
}

#[test]
fn filters_preserve_scoped_summary_counters() {
    let threads = vec![
        make_thread("t-perm", "Perm"),
        make_thread("t-active", "Active"),
        make_thread("t-idle", "Idle"),
    ];
    let meta = HashMap::new();
    let statuses = BTreeMap::new();
    let mut live_phases = HashMap::new();
    live_phases.insert(
        "t-perm".to_string(),
        LiveThreadPhase::PermissionRequired {
            tool_name: Some("write".to_string()),
        },
    );
    live_phases.insert(
        "t-active".to_string(),
        LiveThreadPhase::Thinking {
            snippet: None,
            elapsed_s: 2,
        },
    );

    let mut subagents = HashMap::new();
    subagents.insert(
        "t-active".to_string(),
        vec![SubagentSnapshot {
            id: "sa-1".to_string(),
            role: "Research".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: None,
            status: SubagentStatus::Running,
            started_at_ms: 100,
            completed_at_ms: None,
        }],
    );

    let mut queued = HashMap::new();
    queued.insert("t-idle".to_string(), 1);

    let queue_paused = HashSet::new();
    let billed = HashMap::new();
    let context = HashMap::new();
    let agent_meta = HashMap::new();
    let pending = HashMap::new();
    let pinned = HashSet::new();
    let unread = HashSet::new();
    let profile_overrides = HashMap::new();

    let input = TowerProjectionInput {
        threads: &threads,
        thread_meta: &meta,
        thread_statuses: &statuses,
        live_phases: &live_phases,
        thread_subagents: &subagents,
        thread_queued_turns: &queued,
        thread_queue_paused: &queue_paused,
        thread_billed_tokens: &billed,
        thread_context_usage: &context,
        thread_agent_meta: &agent_meta,
        pending_permissions: &pending,
        pinned_threads: &pinned,
        active_thread_id: "t-idle",
        unread_attention_or_dirty: &unread,
        profile_overrides: &profile_overrides,
        inbox_items: &[],
    };

    let attn = build_tower_snapshot(&input, &TowerScope::Workspace, TowerFilter::Attention);
    assert_eq!(attn.rows.len(), 1);
    assert_eq!(attn.rows[0].thread_id, "t-perm");
    assert_eq!(attn.total_threads, 3);
    assert_eq!(attn.attention_count, 1);
    assert_eq!(attn.active_count, 1);
    assert_eq!(attn.idle_count, 1);
    assert_eq!(attn.subagent_count, 1);
    assert_eq!(attn.queued_count, 1);

    let active = build_tower_snapshot(&input, &TowerScope::Workspace, TowerFilter::Active);
    assert_eq!(active.rows.len(), 1);
    assert_eq!(active.rows[0].thread_id, "t-active");
    assert_eq!(active.total_threads, 3);
    assert_eq!(active.attention_count, 1);
    assert_eq!(active.active_count, 1);
    assert_eq!(active.idle_count, 1);
    assert_eq!(active.subagent_count, 1);
    assert_eq!(active.queued_count, 1);
}

#[test]
fn tower_filter_default_cycle_and_labels() {
    assert_eq!(TowerFilter::default(), TowerFilter::Recent);
    assert_eq!(TowerFilter::Recent.label(), "recent");
    assert_eq!(TowerFilter::Attention.label(), "attention");
    assert_eq!(TowerFilter::Active.label(), "active");
    assert_eq!(TowerFilter::Inbox.label(), "inbox");
    assert_eq!(TowerFilter::All.label(), "all");

    assert_eq!(TowerFilter::Recent.next(), TowerFilter::All);
    assert_eq!(TowerFilter::All.next(), TowerFilter::Attention);
    assert_eq!(TowerFilter::Attention.next(), TowerFilter::Active);
    assert_eq!(TowerFilter::Active.next(), TowerFilter::Inbox);
    assert_eq!(TowerFilter::Inbox.next(), TowerFilter::Recent);
}

#[test]
fn recent_filter_hides_stale_or_untouched_idle_threads_and_keeps_active_signals() {
    let now_ms = 10_000_000u64;
    let threads = vec![
        make_thread("t-stale-idle", "Stale Idle"),
        make_thread("t-missing-idle", "Missing Idle"),
        make_thread("t-cutoff-idle", "Cutoff Idle"),
        make_thread("t-fresh-idle", "Fresh Idle"),
        make_thread("t-perm-stale", "Perm Stale"),
        make_thread("t-err-missing", "Err Missing"),
        make_thread("t-active-missing", "Active Missing"),
        make_thread("t-queued-stale", "Queued Stale"),
    ];
    let meta = HashMap::new();
    let statuses = BTreeMap::new();
    let mut live_phases = HashMap::new();
    live_phases.insert("t-err-missing".to_string(), LiveThreadPhase::Error);
    live_phases.insert(
        "t-active-missing".to_string(),
        LiveThreadPhase::Thinking {
            snippet: None,
            elapsed_s: 1,
        },
    );
    let mut pending = HashMap::new();
    pending.insert(
        "t-perm-stale".to_string(),
        TowerPendingPermissionPreview {
            request_id: "req-1".to_string(),
            tool_name: Some("bash".to_string()),
            command_preview: "ls".to_string(),
            option_count: 2,
        },
    );
    let mut queued = HashMap::new();
    queued.insert("t-queued-stale".to_string(), 1);
    let subagents = HashMap::new();
    let queue_paused = HashSet::new();
    let billed = HashMap::new();
    let context = HashMap::new();
    let agent_meta = HashMap::new();
    let pinned = HashSet::new();
    let unread = HashSet::new();
    let profile_overrides = HashMap::new();

    let mut last_activity = HashMap::new();
    last_activity.insert(
        "t-stale-idle".to_string(),
        now_ms - DEFAULT_TOWER_RECENT_WINDOW_MS - 1,
    );
    last_activity.insert(
        "t-cutoff-idle".to_string(),
        now_ms - DEFAULT_TOWER_RECENT_WINDOW_MS,
    );
    last_activity.insert("t-fresh-idle".to_string(), now_ms - 60_000);
    last_activity.insert(
        "t-perm-stale".to_string(),
        now_ms - DEFAULT_TOWER_RECENT_WINDOW_MS - 500_000,
    );
    last_activity.insert(
        "t-queued-stale".to_string(),
        now_ms - DEFAULT_TOWER_RECENT_WINDOW_MS - 500_000,
    );

    let input = TowerProjectionInput {
        threads: &threads,
        thread_meta: &meta,
        thread_statuses: &statuses,
        live_phases: &live_phases,
        thread_subagents: &subagents,
        thread_queued_turns: &queued,
        thread_queue_paused: &queue_paused,
        thread_billed_tokens: &billed,
        thread_context_usage: &context,
        thread_agent_meta: &agent_meta,
        pending_permissions: &pending,
        pinned_threads: &pinned,
        active_thread_id: "t-stale-idle",
        unread_attention_or_dirty: &unread,
        profile_overrides: &profile_overrides,
        inbox_items: &[],
    };

    let recent = build_tower_snapshot_with_recency(
        &input,
        &TowerScope::Workspace,
        TowerFilter::Recent,
        &last_activity,
        now_ms,
        DEFAULT_TOWER_RECENT_WINDOW_MS,
    );
    let visible: HashSet<&str> = recent.rows.iter().map(|r| r.thread_id.as_str()).collect();
    assert!(visible.contains("t-cutoff-idle"));
    assert!(visible.contains("t-fresh-idle"));
    assert!(visible.contains("t-perm-stale"));
    assert!(visible.contains("t-err-missing"));
    assert!(visible.contains("t-active-missing"));
    assert!(visible.contains("t-queued-stale"));
    assert!(!visible.contains("t-stale-idle"));
    assert!(!visible.contains("t-missing-idle"));
    assert_eq!(recent.hidden_quiet_count, 2);
    assert_eq!(recent.total_threads, 8);
    assert_eq!(recent.attention_count, 2);
    assert_eq!(recent.active_count, 1);
    assert_eq!(recent.idle_count, 5);

    let all = build_tower_snapshot_with_recency(
        &input,
        &TowerScope::Workspace,
        TowerFilter::All,
        &last_activity,
        now_ms,
        DEFAULT_TOWER_RECENT_WINDOW_MS,
    );
    assert_eq!(all.rows.len(), 8);
    assert_eq!(all.hidden_quiet_count, 0);
}

#[test]
fn stalled_ranks_between_permission_and_error_and_stays_in_attention_and_recent() {
    let now_ms = 50_000_000u64;
    let threads = vec![
        make_thread("t-idle", "Idle"),
        make_thread("t-queued", "Queued"),
        make_thread("t-active", "Active"),
        make_thread("t-error", "Error"),
        make_thread("t-stalled", "Stalled"),
        make_thread("t-perm", "Perm"),
    ];
    let (meta, statuses, subagents, queue_paused) = (
        HashMap::new(),
        BTreeMap::new(),
        HashMap::new(),
        HashSet::new(),
    );
    let (billed, context, agent_meta, pinned, unread, profiles) = (
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashSet::new(),
        HashSet::new(),
        HashMap::new(),
    );
    let live_phases = HashMap::from([
        ("t-error".to_string(), LiveThreadPhase::Error),
        (
            "t-stalled".to_string(),
            LiveThreadPhase::Stalled { silent_s: 900 },
        ),
        (
            "t-active".to_string(),
            LiveThreadPhase::WaitingForModel { elapsed_s: 5 },
        ),
    ]);
    let pending = HashMap::from([(
        "t-perm".to_string(),
        TowerPendingPermissionPreview {
            request_id: "r1".to_string(),
            tool_name: Some("bash".to_string()),
            command_preview: "ls".to_string(),
            option_count: 2,
        },
    )]);
    let queued = HashMap::from([("t-queued".to_string(), 1)]);
    let last_activity = HashMap::from([(
        "t-stalled".to_string(),
        now_ms - DEFAULT_TOWER_RECENT_WINDOW_MS - 600_000,
    )]);
    let input = TowerProjectionInput {
        threads: &threads,
        thread_meta: &meta,
        thread_statuses: &statuses,
        live_phases: &live_phases,
        thread_subagents: &subagents,
        thread_queued_turns: &queued,
        thread_queue_paused: &queue_paused,
        thread_billed_tokens: &billed,
        thread_context_usage: &context,
        thread_agent_meta: &agent_meta,
        pending_permissions: &pending,
        pinned_threads: &pinned,
        active_thread_id: "t-idle",
        unread_attention_or_dirty: &unread,
        profile_overrides: &profiles,
        inbox_items: &[],
    };
    let all = build_tower_snapshot(&input, &TowerScope::Workspace, TowerFilter::All);
    let ids: Vec<&str> = all.rows.iter().map(|r| r.thread_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "t-perm",
            "t-stalled",
            "t-error",
            "t-active",
            "t-queued",
            "t-idle"
        ]
    );
    assert_eq!(
        (all.rows[1].phase_tone, all.rows[1].phase_label.as_str()),
        (TowerPhaseTone::Attention, "⚠ stalled 15m")
    );
    assert_eq!(all.attention_count, 3);
    let attn = build_tower_snapshot(&input, &TowerScope::Workspace, TowerFilter::Attention);
    assert!(attn.rows.iter().any(|r| r.thread_id == "t-stalled"));
    let recent = build_tower_snapshot_with_recency(
        &input,
        &TowerScope::Workspace,
        TowerFilter::Recent,
        &last_activity,
        now_ms,
        DEFAULT_TOWER_RECENT_WINDOW_MS,
    );
    assert!(recent.rows.iter().any(|r| r.thread_id == "t-stalled"));
}
