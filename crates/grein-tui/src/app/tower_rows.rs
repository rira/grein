use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use grein_core::{ContextUsage, ThreadKind};

use crate::engine_port::{SubagentSnapshot, SubagentStatus, ThreadMeta};
use crate::render::live_phase::LiveThreadPhase;

use super::thread_store::{ThreadAgentMetaTuple, ThreadItem};
use super::threads::display_thread_title;

pub const DEFAULT_TOWER_RECENT_WINDOW_MS: u64 = 30 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TowerScope {
    Workspace,
    Group(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TowerFilter {
    #[default]
    Recent,
    Attention,
    Active,
    All,
}

impl TowerFilter {
    pub const fn next(self) -> Self {
        match self {
            Self::Recent => Self::All,
            Self::All => Self::Attention,
            Self::Attention => Self::Active,
            Self::Active => Self::Recent,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Attention => "attention",
            Self::Active => "active",
            Self::All => "all",
        }
    }

    pub fn matches(self, tone: TowerPhaseTone) -> bool {
        match self {
            Self::Recent | Self::All => true,
            Self::Attention => matches!(tone, TowerPhaseTone::Attention | TowerPhaseTone::Error),
            Self::Active => tone == TowerPhaseTone::Active,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TowerPermissionMode {
    AllowOnce,
    AllowSession,
    AllowThread,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TowerPhaseTone {
    Attention,
    Error,
    Active,
    Queued,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TowerPendingPermissionPreview {
    pub request_id: String,
    pub tool_name: Option<String>,
    pub command_preview: String,
    pub option_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TowerHitRow {
    pub screen_y: u16,
    pub thread_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TowerRow {
    pub thread_id: String,
    pub title: String,
    pub branch: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub is_terminal: bool,
    pub profile_badge: Option<String>,
    pub profile_badge_tone: Option<String>,
    pub profile_prompt_on_enter: bool,
    pub urgency_rank: u8,
    pub phase_label: String,
    pub phase_tone: TowerPhaseTone,
    pub active_subagents: usize,
    pub queued_turns: usize,
    pub queue_paused: bool,
    pub diff_added: usize,
    pub diff_deleted: usize,
    pub diff_dirty: usize,
    pub billed_tokens: u64,
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    pub pending_permission: Option<TowerPendingPermissionPreview>,
    pub is_pinned: bool,
    pub is_active: bool,
    pub has_unread: bool,
    pub is_recent: bool,
}

fn is_always_visible_in_recent(
    phase_tone: TowerPhaseTone,
    queued_turns: usize,
    has_pending_permission: bool,
) -> bool {
    matches!(
        phase_tone,
        TowerPhaseTone::Attention
            | TowerPhaseTone::Error
            | TowerPhaseTone::Active
            | TowerPhaseTone::Queued
    ) || queued_turns > 0
        || has_pending_permission
}

impl TowerRow {
    pub fn is_visible_in_recent(&self) -> bool {
        self.is_recent
            || is_always_visible_in_recent(
                self.phase_tone,
                self.queued_turns,
                self.pending_permission.is_some(),
            )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TowerSnapshot {
    pub rows: Vec<TowerRow>,
    pub attention_count: usize,
    pub active_count: usize,
    pub idle_count: usize,
    pub subagent_count: usize,
    pub queued_count: usize,
    pub total_threads: usize,
    pub hidden_quiet_count: usize,
}

pub struct TowerProjectionInput<'a> {
    pub threads: &'a [ThreadItem],
    pub thread_meta: &'a HashMap<String, ThreadMeta>,
    pub thread_statuses: &'a BTreeMap<String, String>,
    pub live_phases: &'a HashMap<String, LiveThreadPhase>,
    pub thread_subagents: &'a HashMap<String, Vec<SubagentSnapshot>>,
    pub thread_queued_turns: &'a HashMap<String, usize>,
    pub thread_queue_paused: &'a HashSet<String>,
    pub thread_billed_tokens: &'a HashMap<String, u64>,
    pub thread_context_usage: &'a HashMap<String, ContextUsage>,
    pub thread_agent_meta: &'a HashMap<String, ThreadAgentMetaTuple>,
    pub pending_permissions: &'a HashMap<String, TowerPendingPermissionPreview>,
    pub pinned_threads: &'a HashSet<String>,
    pub active_thread_id: &'a str,
    pub unread_attention_or_dirty: &'a HashSet<String>,
    pub profile_overrides: &'a HashMap<String, (Option<String>, Option<String>, bool)>,
}

pub fn collect_group_descendants(
    thread_meta: &HashMap<String, ThreadMeta>,
    group_id: &str,
) -> HashSet<String> {
    let mut visited = HashSet::new();
    let mut descendants = HashSet::new();
    let mut queue = VecDeque::new();

    visited.insert(group_id.to_string());
    queue.push_back(group_id.to_string());

    while let Some(current) = queue.pop_front() {
        for meta in thread_meta.values() {
            if meta.parent_thread_id.as_deref() != Some(current.as_str()) {
                continue;
            }
            if !visited.insert(meta.thread_id.clone()) {
                continue;
            }
            queue.push_back(meta.thread_id.clone());
            if meta.kind != ThreadKind::Group {
                descendants.insert(meta.thread_id.clone());
            }
        }
    }

    descendants
}

pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens == 0 {
        "-".to_string()
    } else if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 1_000_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        format!("{:.2}M", tokens as f64 / 1_000_000.0)
    }
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn resolve_urgency_and_phase(
    live_phase: Option<&LiveThreadPhase>,
    raw_status: Option<&str>,
    pending_permission: Option<&TowerPendingPermissionPreview>,
    active_subagents: usize,
    queued_turns: usize,
    queue_paused: bool,
    is_terminal: bool,
) -> (u8, String, TowerPhaseTone) {
    if pending_permission.is_some()
        || matches!(live_phase, Some(LiveThreadPhase::PermissionRequired { .. }))
        || matches!(raw_status, Some("permission_required" | "permission"))
    {
        let label = match pending_permission.and_then(|p| non_empty_trimmed(p.tool_name.as_deref()))
        {
            Some(tool) => format!("⚠ approve: {tool}"),
            None => match live_phase {
                Some(phase @ LiveThreadPhase::PermissionRequired { .. }) => phase.telemetry_label(),
                _ => "⚠ permission".to_string(),
            },
        };
        return (0, label, TowerPhaseTone::Attention);
    }

    if matches!(live_phase, Some(LiveThreadPhase::Error)) || raw_status == Some("error") {
        return (1, "✗ error".to_string(), TowerPhaseTone::Error);
    }

    if let Some(phase) = live_phase.filter(|p| {
        matches!(
            p,
            LiveThreadPhase::RunningTools { .. }
                | LiveThreadPhase::Thinking { .. }
                | LiveThreadPhase::RunningSubagents { .. }
                | LiveThreadPhase::Responding { .. }
                | LiveThreadPhase::Connecting { .. }
                | LiveThreadPhase::WaitingForModel { .. }
                | LiveThreadPhase::Cancelling
        )
    }) {
        return (2, phase.telemetry_label(), TowerPhaseTone::Active);
    }

    if raw_status == Some("cancelling") {
        return (2, "cancelling".to_string(), TowerPhaseTone::Active);
    }

    if active_subagents > 0 {
        let label = if active_subagents == 1 {
            "1 subagent".to_string()
        } else {
            format!("{active_subagents} subagents")
        };
        return (2, label, TowerPhaseTone::Active);
    }

    if let Some(status) = raw_status.filter(|s| {
        matches!(
            *s,
            "streaming" | "executing" | "thinking" | "connecting" | "waiting"
        )
    }) {
        return (2, status.to_string(), TowerPhaseTone::Active);
    }

    if queued_turns > 0 {
        let label = if queue_paused {
            format!("queued ({queued_turns}, paused)")
        } else {
            format!("queued ({queued_turns})")
        };
        return (3, label, TowerPhaseTone::Queued);
    }

    let idle_label = if is_terminal { "shell" } else { "idle" };
    (4, idle_label.to_string(), TowerPhaseTone::Idle)
}

pub fn build_tower_snapshot(
    input: &TowerProjectionInput<'_>,
    scope: &TowerScope,
    filter: TowerFilter,
) -> TowerSnapshot {
    build_tower_snapshot_inner(input, scope, filter, None)
}

pub fn build_tower_snapshot_with_recency(
    input: &TowerProjectionInput<'_>,
    scope: &TowerScope,
    filter: TowerFilter,
    last_activity_at_ms: &HashMap<String, u64>,
    now_ms: u64,
    recent_window_ms: u64,
) -> TowerSnapshot {
    build_tower_snapshot_inner(
        input,
        scope,
        filter,
        Some((last_activity_at_ms, now_ms, recent_window_ms)),
    )
}

fn build_tower_snapshot_inner(
    input: &TowerProjectionInput<'_>,
    scope: &TowerScope,
    filter: TowerFilter,
    recency: Option<(&HashMap<String, u64>, u64, u64)>,
) -> TowerSnapshot {
    let group_descendants = match scope {
        TowerScope::Workspace => None,
        TowerScope::Group(group_id) => Some(collect_group_descendants(input.thread_meta, group_id)),
    };

    let mut snapshot = TowerSnapshot::default();
    let mut rows = Vec::new();

    for thread in input.threads {
        let meta = input.thread_meta.get(&thread.id);
        if meta.is_some_and(|m| m.kind == ThreadKind::Group) {
            continue;
        }
        if let Some(ref allowed) = group_descendants {
            if !allowed.contains(&thread.id) {
                continue;
            }
        }

        let is_terminal = meta.is_some_and(|m| m.kind == ThreadKind::Terminal);
        let active_subagents = input
            .thread_subagents
            .get(&thread.id)
            .map(|subs| {
                subs.iter()
                    .filter(|s| s.status == SubagentStatus::Running)
                    .count()
            })
            .unwrap_or(0);
        let queued_turns = input
            .thread_queued_turns
            .get(&thread.id)
            .copied()
            .unwrap_or(0);
        let queue_paused = input.thread_queue_paused.contains(&thread.id);
        let pending_permission = input.pending_permissions.get(&thread.id).cloned();
        let live_phase = input.live_phases.get(&thread.id);
        let raw_status = input.thread_statuses.get(&thread.id).map(String::as_str);

        let (urgency_rank, phase_label, phase_tone) = resolve_urgency_and_phase(
            live_phase,
            raw_status,
            pending_permission.as_ref(),
            active_subagents,
            queued_turns,
            queue_paused,
            is_terminal,
        );

        snapshot.total_threads += 1;
        snapshot.subagent_count += active_subagents;
        snapshot.queued_count += queued_turns;
        match phase_tone {
            TowerPhaseTone::Attention | TowerPhaseTone::Error => snapshot.attention_count += 1,
            TowerPhaseTone::Active => snapshot.active_count += 1,
            TowerPhaseTone::Queued | TowerPhaseTone::Idle => snapshot.idle_count += 1,
        }

        let is_recent = match recency {
            Some((last_activity_at_ms, now_ms, recent_window_ms)) => last_activity_at_ms
                .get(&thread.id)
                .is_some_and(|&ts| now_ms.saturating_sub(ts) <= recent_window_ms),
            None => true,
        };
        if filter == TowerFilter::Recent {
            if !is_always_visible_in_recent(phase_tone, queued_turns, pending_permission.is_some())
                && !is_recent
            {
                snapshot.hidden_quiet_count += 1;
                continue;
            }
        } else if !filter.matches(phase_tone) {
            continue;
        }

        let context = input.thread_context_usage.get(&thread.id);
        let model = input
            .thread_agent_meta
            .get(&thread.id)
            .and_then(|(m, _, _)| non_empty_trimmed(m.as_deref()));

        let (profile_badge, profile_badge_tone, profile_prompt_on_enter) =
            if let Some((badge, tone, prompt_on_enter)) = input.profile_overrides.get(&thread.id) {
                (badge.clone(), tone.clone(), *prompt_on_enter)
            } else {
                (
                    meta.and_then(|m| non_empty_trimmed(m.profile_badge.as_deref())),
                    meta.and_then(|m| non_empty_trimmed(m.profile_badge_tone.as_deref())),
                    meta.is_some_and(|m| m.profile_prompt_on_enter),
                )
            };

        rows.push(TowerRow {
            thread_id: thread.id.clone(),
            title: display_thread_title(thread, meta),
            branch: meta.and_then(|m| non_empty_trimmed(m.git_branch.as_deref())),
            provider: meta.and_then(|m| non_empty_trimmed(m.agent_provider.as_deref())),
            model,
            is_terminal,
            profile_badge,
            profile_badge_tone,
            profile_prompt_on_enter,
            urgency_rank,
            phase_label,
            phase_tone,
            active_subagents,
            queued_turns,
            queue_paused,
            diff_added: meta.map_or(0, |m| m.git_added),
            diff_deleted: meta.map_or(0, |m| m.git_deleted),
            diff_dirty: meta.map_or(0, |m| m.git_dirty),
            billed_tokens: input
                .thread_billed_tokens
                .get(&thread.id)
                .copied()
                .unwrap_or(0),
            context_used: context.map(|c| c.used_tokens),
            context_window: context.map(|c| c.window_tokens),
            pending_permission,
            is_pinned: input.pinned_threads.contains(&thread.id),
            is_active: thread.id == input.active_thread_id,
            has_unread: input.unread_attention_or_dirty.contains(&thread.id),
            is_recent,
        });
    }

    rows.sort_by(|a, b| {
        a.urgency_rank
            .cmp(&b.urgency_rank)
            .then_with(|| b.is_active.cmp(&a.is_active))
            .then_with(|| (b.diff_dirty > 0).cmp(&(a.diff_dirty > 0)))
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.thread_id.cmp(&b.thread_id))
    });

    snapshot.rows = rows;
    snapshot
}

#[cfg(test)]
mod tests {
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
        assert_eq!(TowerFilter::All.label(), "all");

        assert_eq!(TowerFilter::Recent.next(), TowerFilter::All);
        assert_eq!(TowerFilter::All.next(), TowerFilter::Attention);
        assert_eq!(TowerFilter::Attention.next(), TowerFilter::Active);
        assert_eq!(TowerFilter::Active.next(), TowerFilter::Recent);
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
}
