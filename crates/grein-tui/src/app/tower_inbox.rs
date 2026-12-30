use std::collections::HashSet;
use std::time::Instant;

use grein_core::{
    ReviewItem, ReviewItemId, ReviewItemKind, ReviewItemPriority, ReviewItemStatus, ThreadKind,
};

use crate::link_opener::{prepare_link_target, ValidatedLinkTarget};

use super::dopamine::{
    write_terminal_escape_if_tty, INBOX_NOTIFY_COOLDOWN, MAX_NOTIFIED_INBOX_IDS,
};
use super::render_cache::StatusNoticeKind;
use super::types::{App, AppAction};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TowerRowKey {
    Thread(String),
    Inbox(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TowerInboxRow {
    pub item_id: String,
    pub kind: ReviewItemKind,
    pub priority: ReviewItemPriority,
    pub status: ReviewItemStatus,
    pub title: String,
    pub summary: String,
    pub target: Option<String>,
    pub thread_id: Option<String>,
    pub workspace_root: Option<String>,
    pub source_agent: Option<String>,
    pub updated_at_ms: i64,
}

impl TowerInboxRow {
    #[must_use]
    pub fn from_review_item(item: &ReviewItem) -> Self {
        Self {
            item_id: item.id.to_string(),
            kind: item.kind,
            priority: item.priority,
            status: item.status,
            title: item.title.clone(),
            summary: item.summary.clone(),
            target: item.target.clone(),
            thread_id: item.thread_id.map(|id| id.to_string()),
            workspace_root: item.workspace_root.clone(),
            source_agent: item.source_agent.clone(),
            updated_at_ms: item.updated_at_ms,
        }
    }

    #[must_use]
    pub const fn kind_badge(&self) -> &'static str {
        inbox_kind_badge(self.kind)
    }

    #[must_use]
    pub const fn priority_badge(&self) -> Option<&'static str> {
        inbox_priority_badge(self.priority)
    }

    #[must_use]
    pub const fn status_label(&self) -> &'static str {
        match self.status {
            ReviewItemStatus::Pending => "pending",
            ReviewItemStatus::InReview => "in review",
            ReviewItemStatus::Approved => "approved",
            ReviewItemStatus::ChangesRequested => "changes",
            ReviewItemStatus::Dismissed => "dismissed",
        }
    }

    #[must_use]
    pub fn http_target_url(&self) -> Option<&str> {
        let raw = self.target.as_deref()?.trim();
        is_http_or_https_url(raw).then_some(raw)
    }
}

#[must_use]
pub const fn inbox_kind_badge(kind: ReviewItemKind) -> &'static str {
    match kind {
        ReviewItemKind::Pr => "[PR]",
        ReviewItemKind::Artifact => "[ART]",
        ReviewItemKind::Decision => "[DEC]",
        ReviewItemKind::Blocker => "[BLK]",
    }
}

#[must_use]
pub const fn inbox_priority_badge(priority: ReviewItemPriority) -> Option<&'static str> {
    match priority {
        ReviewItemPriority::Critical => Some("CRIT"),
        ReviewItemPriority::High => Some("HIGH"),
        ReviewItemPriority::Normal | ReviewItemPriority::Low => None,
    }
}

#[must_use]
pub fn is_http_or_https_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|head| head.eq_ignore_ascii_case("https://"))
}

pub fn sort_review_items(items: &mut [ReviewItem]) {
    items.sort_by(|a, b| {
        a.priority
            .sort_rank()
            .cmp(&b.priority.sort_rank())
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
            .then_with(|| a.id.0.cmp(&b.id.0))
    });
}

#[must_use]
pub fn project_inbox_rows(
    items: &[ReviewItem],
    group_descendants: Option<&HashSet<String>>,
) -> Vec<TowerInboxRow> {
    let mut rows: Vec<TowerInboxRow> = items
        .iter()
        .filter(|item| !item.status.is_terminal())
        .filter(|item| match group_descendants {
            None => true,
            Some(allowed) => item
                .thread_id
                .map(|tid| tid.to_string())
                .is_some_and(|tid| allowed.contains(&tid)),
        })
        .map(TowerInboxRow::from_review_item)
        .collect();

    rows.sort_by(|a, b| {
        a.priority
            .sort_rank()
            .cmp(&b.priority.sort_rank())
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
            .then_with(|| a.item_id.cmp(&b.item_id))
    });
    rows
}

#[must_use]
pub fn sanitize_target_for_notice(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_inbox_notification_body(item: &ReviewItem) -> String {
    let kind = inbox_kind_badge(item.kind);
    match inbox_priority_badge(item.priority) {
        Some(prio) => format!("{kind} [{prio}] {}", item.title),
        None => format!("{kind} {}", item.title),
    }
}

impl App {
    fn record_notified_inbox_id(&mut self, id_str: String) {
        if self.dopamine.notified_inbox_ids.contains(&id_str) {
            return;
        }
        while self.dopamine.notified_inbox_ids.len() >= MAX_NOTIFIED_INBOX_IDS {
            let Some(oldest) = self.dopamine.notified_inbox_order.pop_front() else {
                self.dopamine.notified_inbox_ids.clear();
                break;
            };
            self.dopamine.notified_inbox_ids.remove(&oldest);
        }
        self.dopamine.notified_inbox_ids.insert(id_str.clone());
        self.dopamine.notified_inbox_order.push_back(id_str);
    }

    fn forget_notified_inbox_id(&mut self, id_str: &str) {
        if self.dopamine.notified_inbox_ids.remove(id_str) {
            self.dopamine
                .notified_inbox_order
                .retain(|existing| existing != id_str);
        }
    }

    pub fn apply_inbox_items_snapshot(
        &mut self,
        items: Vec<ReviewItem>,
        seed_notifications_silently: bool,
    ) {
        let mut open: Vec<ReviewItem> = items
            .into_iter()
            .filter(|item| !item.status.is_terminal())
            .collect();
        sort_review_items(&mut open);
        let open_ids: HashSet<String> = open.iter().map(|item| item.id.to_string()).collect();
        self.dopamine
            .notified_inbox_ids
            .retain(|id| open_ids.contains(id));
        self.dopamine
            .notified_inbox_order
            .retain(|id| open_ids.contains(id));
        if seed_notifications_silently {
            for item in open.iter().take(MAX_NOTIFIED_INBOX_IDS) {
                self.record_notified_inbox_id(item.id.to_string());
            }
        }
        self.interaction.inbox_items = open;
        if self.is_control_tower_visible() {
            self.sync_control_tower_selection();
        }
    }

    pub fn upsert_inbox_item(&mut self, item: ReviewItem) -> bool {
        let id_str = item.id.to_string();
        if item.status.is_terminal() {
            self.interaction
                .inbox_items
                .retain(|existing| existing.id != item.id);
            self.forget_notified_inbox_id(&id_str);
            if self.is_control_tower_visible() {
                self.sync_control_tower_selection();
            }
            return false;
        }
        let is_new_for_notify = !self.dopamine.notified_inbox_ids.contains(&id_str);
        if let Some(existing) = self
            .interaction
            .inbox_items
            .iter_mut()
            .find(|existing| existing.id == item.id)
        {
            *existing = item;
        } else {
            self.interaction.inbox_items.push(item);
        }
        sort_review_items(&mut self.interaction.inbox_items);
        if self.is_control_tower_visible() {
            self.sync_control_tower_selection();
        }
        is_new_for_notify
    }

    pub fn remove_inbox_item(&mut self, item_id: &ReviewItemId) {
        self.interaction
            .inbox_items
            .retain(|existing| &existing.id != item_id);
        self.forget_notified_inbox_id(&item_id.to_string());
        if self.is_control_tower_visible() {
            self.sync_control_tower_selection();
        }
    }

    pub fn maybe_notify_inbox_item_at(
        &mut self,
        item: &ReviewItem,
        now: Instant,
    ) -> Option<String> {
        if item.status.is_terminal() {
            return None;
        }
        let id_str = item.id.to_string();
        if self.dopamine.notified_inbox_ids.contains(&id_str) {
            return None;
        }
        self.record_notified_inbox_id(id_str);

        if !self.dopamine.desktop_notifications || self.interaction.terminal_focused {
            return None;
        }
        if self
            .dopamine
            .last_inbox_notify_at
            .is_some_and(|last| now.saturating_duration_since(last) < INBOX_NOTIFY_COOLDOWN)
        {
            return None;
        }

        self.dopamine.last_inbox_notify_at = Some(now);
        let body = format_inbox_notification_body(item);
        self.services
            .terminal
            .encode_notification("Grein · Inbox", &body)
    }

    pub fn notify_inbox_item_if_eligible(&mut self, item: &ReviewItem) {
        if let Some(seq) = self.maybe_notify_inbox_item_at(item, Instant::now()) {
            write_terminal_escape_if_tty(&seq);
        }
    }

    fn find_thread_for_workspace(&self, workspace_root: &str) -> Option<String> {
        let trimmed = workspace_root.trim();
        if trimmed.is_empty() {
            return None;
        }
        let target_norm = trimmed.trim_end_matches('/');
        self.thread_store
            .threads
            .iter()
            .filter(|t| {
                self.thread_store
                    .thread_meta
                    .get(&t.id)
                    .is_none_or(|m| m.kind != ThreadKind::Group)
            })
            .find(|t| {
                self.thread_store.thread_meta.get(&t.id).is_some_and(|m| {
                    let ws_matches = m
                        .workspace_root
                        .as_deref()
                        .map(|p| p.trim().trim_end_matches('/'))
                        == Some(target_norm);
                    let cwd_matches = m.cwd.as_deref().map(|p| p.trim().trim_end_matches('/'))
                        == Some(target_norm);
                    ws_matches || cwd_matches
                })
            })
            .map(|t| t.id.clone())
    }

    pub(super) fn resolve_inbox_jump_thread(&self, item: &ReviewItem) -> Option<String> {
        if let Some(tid) = item.thread_id.map(|id| id.to_string()) {
            if self.thread_store.threads.iter().any(|t| t.id == tid) {
                return Some(tid);
            }
        }
        item.workspace_root
            .as_deref()
            .and_then(|ws| self.find_thread_for_workspace(ws))
    }

    pub(super) fn jump_to_inbox_item(&mut self, item_id: &str) {
        let Some(item) = self
            .interaction
            .inbox_items
            .iter()
            .find(|item| item.id.to_string() == item_id)
            .cloned()
        else {
            return;
        };
        if let Some(tid) = self.resolve_inbox_jump_thread(&item) {
            self.jump_to_tower_thread(&tid);
        } else {
            self.set_typed_notice(
                StatusNoticeKind::Info,
                "No linked thread or workspace found for review item",
                None,
            );
        }
    }

    fn open_http_inbox_target(&mut self, raw_target: &str) {
        match prepare_link_target(raw_target) {
            Ok(ValidatedLinkTarget::Url(url)) => {
                self.pending_actions.push_back(AppAction::OpenLink { url });
                self.set_typed_notice(StatusNoticeKind::Info, "Opening target link...", None);
            }
            Ok(ValidatedLinkTarget::FilePath(_)) | Err(_) => {
                self.set_typed_notice(
                    StatusNoticeKind::Warning,
                    format!("Invalid target URL: {raw_target}"),
                    None,
                );
            }
        }
    }

    pub(super) fn advance_tower_selection_after_inbox_action(&mut self, resolved_id: &str) {
        self.interaction
            .inbox_items
            .retain(|existing| existing.id.to_string() != resolved_id);
        self.forget_notified_inbox_id(resolved_id);
        if self.is_control_tower_visible() {
            self.sync_control_tower_selection();
        }
    }

    pub(super) fn open_inbox_item_target(&mut self, item_id: &str) {
        let Some(item) = self
            .interaction
            .inbox_items
            .iter()
            .find(|item| item.id.to_string() == item_id)
            .cloned()
        else {
            return;
        };

        let Some(raw_target) = item
            .target
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            self.set_typed_notice(
                StatusNoticeKind::Info,
                "Review item has no target URL or path",
                None,
            );
            return;
        };

        if is_http_or_https_url(raw_target) {
            self.open_http_inbox_target(raw_target);
            return;
        }
        let safe_target = sanitize_target_for_notice(raw_target);
        if let Some(tid) = self.resolve_inbox_jump_thread(&item) {
            self.jump_to_tower_thread(&tid);
        }
        self.set_typed_notice(
            StatusNoticeKind::Info,
            format!("Local target: {safe_target}"),
            None,
        );
    }
}
