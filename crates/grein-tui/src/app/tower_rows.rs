use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use grein_core::{ContextUsage, ReviewItem, ThreadKind};

use crate::engine_port::{SubagentSnapshot, SubagentStatus, ThreadMeta};
use crate::render::live_phase::LiveThreadPhase;

use super::thread_store::{ThreadAgentMetaTuple, ThreadItem};
use super::threads::display_thread_title;
pub use super::tower_inbox::{project_inbox_rows, TowerInboxRow, TowerRowKey};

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
    Inbox,
    All,
}

impl TowerFilter {
    pub const fn next(self) -> Self {
        match self {
            Self::Recent => Self::All,
            Self::All => Self::Attention,
            Self::Attention => Self::Active,
            Self::Active => Self::Inbox,
            Self::Inbox => Self::Recent,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Attention => "attention",
            Self::Active => "active",
            Self::Inbox => "inbox",
            Self::All => "all",
        }
    }

    pub fn matches(self, tone: TowerPhaseTone) -> bool {
        match self {
            Self::Recent | Self::All => true,
            Self::Attention => matches!(tone, TowerPhaseTone::Attention | TowerPhaseTone::Error),
            Self::Active => tone == TowerPhaseTone::Active,
            Self::Inbox => false,
        }
    }

    pub const fn shows_inbox(self) -> bool {
        !matches!(self, Self::Active)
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
    pub key: TowerRowKey,
}

impl TowerHitRow {
    pub fn thread(screen_y: u16, thread_id: impl Into<String>) -> Self {
        let tid = thread_id.into();
        Self {
            screen_y,
            key: TowerRowKey::Thread(tid.clone()),
            thread_id: tid,
        }
    }

    pub fn inbox(screen_y: u16, item_id: impl Into<String>) -> Self {
        let id = item_id.into();
        Self {
            screen_y,
            thread_id: String::new(),
            key: TowerRowKey::Inbox(id),
        }
    }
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
    pub inbox_rows: Vec<TowerInboxRow>,
    pub inbox_count: usize,
    pub attention_count: usize,
    pub active_count: usize,
    pub idle_count: usize,
    pub subagent_count: usize,
    pub queued_count: usize,
    pub total_threads: usize,
    pub hidden_quiet_count: usize,
}

impl TowerSnapshot {
    #[must_use]
    pub fn visible_len(&self) -> usize {
        self.inbox_rows.len() + self.rows.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inbox_rows.is_empty() && self.rows.is_empty()
    }

    #[must_use]
    pub fn row_key_at(&self, idx: usize) -> Option<TowerRowKey> {
        if let Some(inbox) = self.inbox_rows.get(idx) {
            return Some(TowerRowKey::Inbox(inbox.item_id.clone()));
        }
        self.rows
            .get(idx.checked_sub(self.inbox_rows.len())?)
            .map(|row| TowerRowKey::Thread(row.thread_id.clone()))
    }

    #[must_use]
    pub fn position_of_key(&self, key: &TowerRowKey) -> Option<usize> {
        match key {
            TowerRowKey::Inbox(id) => self.inbox_rows.iter().position(|r| r.item_id == *id),
            TowerRowKey::Thread(tid) => self
                .rows
                .iter()
                .position(|r| r.thread_id == *tid)
                .map(|i| self.inbox_rows.len() + i),
        }
    }

    #[must_use]
    pub fn inbox_row_at(&self, idx: usize) -> Option<&TowerInboxRow> {
        self.inbox_rows.get(idx)
    }

    #[must_use]
    pub fn thread_row_at(&self, idx: usize) -> Option<&TowerRow> {
        let thread_idx = idx.checked_sub(self.inbox_rows.len())?;
        self.rows.get(thread_idx)
    }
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
    pub inbox_items: &'a [ReviewItem],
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

    if let Some(phase @ LiveThreadPhase::Stalled { .. }) = live_phase {
        return (1, phase.compact_label(), TowerPhaseTone::Attention);
    }

    if matches!(live_phase, Some(LiveThreadPhase::Error)) || raw_status == Some("error") {
        return (2, "✗ error".to_string(), TowerPhaseTone::Error);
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
        return (3, phase.telemetry_label(), TowerPhaseTone::Active);
    }

    if raw_status == Some("cancelling") {
        return (3, "cancelling".to_string(), TowerPhaseTone::Active);
    }

    if active_subagents > 0 {
        let label = if active_subagents == 1 {
            "1 subagent".to_string()
        } else {
            format!("{active_subagents} subagents")
        };
        return (3, label, TowerPhaseTone::Active);
    }

    if let Some(status) = raw_status.filter(|s| {
        matches!(
            *s,
            "streaming" | "executing" | "thinking" | "connecting" | "waiting"
        )
    }) {
        return (3, status.to_string(), TowerPhaseTone::Active);
    }

    if queued_turns > 0 {
        let label = if queue_paused {
            format!("queued ({queued_turns}, paused)")
        } else {
            format!("queued ({queued_turns})")
        };
        return (4, label, TowerPhaseTone::Queued);
    }

    let idle_label = if is_terminal { "shell" } else { "idle" };
    (5, idle_label.to_string(), TowerPhaseTone::Idle)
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

    let open_inbox = project_inbox_rows(input.inbox_items, group_descendants.as_ref());
    snapshot.inbox_count = open_inbox.len();
    if filter.shows_inbox() {
        snapshot.inbox_rows = open_inbox;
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
#[path = "tower_rows_tests.rs"]
mod tests;
