use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::text::Line;

use crate::engine_port::{PlanEntryStatus, SubagentStatus};
use crate::markdown::LineMeta;
use crate::search::{SearchDirection, SearchMatch};
use crate::theme::ThemePalette;
use crate::transcript::TranscriptBlock;

use super::types::App;

pub type CachedTranscriptPair = (Arc<Vec<Line<'static>>>, Arc<Vec<LineMeta>>);
pub type CachedTranscriptPrefix = (
    TranscriptPrefixKey,
    Arc<Vec<Line<'static>>>,
    Arc<Vec<LineMeta>>,
);

pub const DEFAULT_TOAST_TTL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusNoticeKind {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

impl StatusNoticeKind {
    pub fn from_legacy_message(msg: &str) -> Self {
        if msg.starts_with("✓ ")
            || msg.starts_with("Copied ")
            || msg.starts_with("Joined ")
            || msg.starts_with("Resumed:")
            || msg.starts_with("Expanded ")
            || msg.starts_with("Collapsed ")
            || msg.starts_with("Sidebar ")
            || msg.starts_with("Switched ")
            || msg.starts_with("Worktree ready:")
            || msg.starts_with("Deleted worktree:")
            || msg.starts_with("Set ")
            || msg.starts_with("Reconnected ")
            || msg == "Mouse capture ON"
        {
            Self::Success
        } else if msg.starts_with("Error:")
            || msg.starts_with("✗ ")
            || msg.contains("failed")
            || msg.starts_with("Unknown ")
            || msg.starts_with("Cannot ")
            || msg.starts_with("Invalid ")
        {
            Self::Error
        } else {
            Self::Warning
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusNotice {
    pub kind: StatusNoticeKind,
    pub text: String,
    pub expires_at: Option<Instant>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToastState {
    pub expires_at: Option<Instant>,
    pub toast_text: Option<String>,
    pub notice: Option<StatusNotice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptCacheKey {
    pub thread_id: String,
    pub inner_width: usize,
    pub truecolor: bool,
    pub theme_fp: u64,
    pub content_fp: u64,
    pub content_len: usize,
    pub use_blocks: bool,
    pub blocks_count: usize,
    pub show_turn_receipts: bool,
    pub running_tool_elapsed_sec: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptPrefixKey {
    pub thread_id: String,
    pub inner_width: usize,
    pub truecolor: bool,
    pub theme_fp: u64,
    pub prefix_content_fp: u64,
    pub prefix_block_count: usize,
    pub show_turn_receipts: bool,
    pub running_tool_elapsed_sec: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHighlightCacheKey {
    pub base_key: TranscriptCacheKey,
    pub editing: bool,
    pub direction: SearchDirection,
    pub query: String,
    pub current_index: Option<usize>,
    pub matches_fp: u64,
    pub matches_len: usize,
}

#[derive(Debug, Clone, Default)]
struct ThreadRenderCacheEntry {
    base_key: Option<TranscriptCacheKey>,
    base_lines: Arc<Vec<Line<'static>>>,
    base_meta: Arc<Vec<LineMeta>>,
    prefix_key: Option<TranscriptPrefixKey>,
    prefix_lines: Arc<Vec<Line<'static>>>,
    prefix_meta: Arc<Vec<LineMeta>>,
    search_source_key: Option<(TranscriptCacheKey, String, SearchDirection)>,
    search_source_matches_fp: u64,
    highlight_key: Option<SearchHighlightCacheKey>,
    highlighted_lines: Arc<Vec<Line<'static>>>,
}

#[derive(Debug, Clone, Default)]
pub struct TranscriptRenderCache {
    entries: HashMap<String, ThreadRenderCacheEntry>,
    order: Vec<String>,
    last_search_thread_id: Option<String>,
    hits: u64,
    misses: u64,
    prefix_hits: u64,
}

impl PartialEq for TranscriptRenderCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for TranscriptRenderCache {}

const MAX_CACHED_THREADS: usize = 8;

impl TranscriptRenderCache {
    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn prefix_hits(&self) -> u64 {
        self.prefix_hits
    }

    pub fn invalidate(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.last_search_thread_id = None;
    }

    pub fn remove_thread(&mut self, thread_id: &str) {
        self.entries.remove(thread_id);
        self.order.retain(|id| id != thread_id);
        if self.last_search_thread_id.as_deref() == Some(thread_id) {
            self.last_search_thread_id = None;
        }
    }

    fn touch_thread(&mut self, thread_id: &str) {
        self.order.retain(|id| id != thread_id);
        self.order.push(thread_id.to_string());
        while self.order.len() > MAX_CACHED_THREADS {
            let evicted = self.order.remove(0);
            self.entries.remove(&evicted);
        }
    }

    pub fn get_base(&mut self, key: &TranscriptCacheKey) -> Option<CachedTranscriptPair> {
        let hit = self
            .entries
            .get(&key.thread_id)
            .filter(|e| e.base_key.as_ref() == Some(key))
            .map(|e| (Arc::clone(&e.base_lines), Arc::clone(&e.base_meta)));
        if hit.is_some() {
            self.hits = self.hits.saturating_add(1);
        }
        hit
    }

    pub fn get_prefix(&mut self, key: &TranscriptPrefixKey) -> Option<CachedTranscriptPair> {
        let hit = self
            .entries
            .get(&key.thread_id)
            .filter(|e| e.prefix_key.as_ref() == Some(key))
            .map(|e| (Arc::clone(&e.prefix_lines), Arc::clone(&e.prefix_meta)));
        if hit.is_some() {
            self.prefix_hits = self.prefix_hits.saturating_add(1);
        }
        hit
    }

    pub fn insert_base(
        &mut self,
        key: TranscriptCacheKey,
        lines: Vec<Line<'static>>,
        meta: Vec<LineMeta>,
    ) -> CachedTranscriptPair {
        self.insert_base_with_prefix(key, lines, meta, None)
    }

    pub fn insert_base_with_prefix(
        &mut self,
        key: TranscriptCacheKey,
        lines: Vec<Line<'static>>,
        meta: Vec<LineMeta>,
        prefix: Option<CachedTranscriptPrefix>,
    ) -> CachedTranscriptPair {
        self.misses = self.misses.saturating_add(1);
        let tid = key.thread_id.clone();
        let lines_arc = Arc::new(lines);
        let meta_arc = Arc::new(meta);
        let (prefix_key, prefix_lines, prefix_meta) = match prefix {
            Some((pk, pl, pm)) => (Some(pk), pl, pm),
            None => (None, Arc::new(Vec::new()), Arc::new(Vec::new())),
        };
        self.entries.insert(
            tid.clone(),
            ThreadRenderCacheEntry {
                base_key: Some(key),
                base_lines: Arc::clone(&lines_arc),
                base_meta: Arc::clone(&meta_arc),
                prefix_key,
                prefix_lines,
                prefix_meta,
                search_source_key: None,
                search_source_matches_fp: 0,
                highlight_key: None,
                highlighted_lines: Arc::new(Vec::new()),
            },
        );
        self.touch_thread(&tid);
        (lines_arc, meta_arc)
    }

    pub fn has_fresh_search(
        &self,
        base_key: &TranscriptCacheKey,
        query: &str,
        direction: SearchDirection,
        current_matches_fp: u64,
    ) -> bool {
        self.last_search_thread_id.as_deref() == Some(base_key.thread_id.as_str())
            && self.entries.get(&base_key.thread_id).is_some_and(|e| {
                e.search_source_key
                    .as_ref()
                    .is_some_and(|(k, q, d)| k == base_key && q == query && *d == direction)
                    && e.search_source_matches_fp == current_matches_fp
            })
    }

    pub fn record_search_computed(
        &mut self,
        base_key: TranscriptCacheKey,
        query: String,
        direction: SearchDirection,
        matches_fp: u64,
    ) {
        let tid = base_key.thread_id.clone();
        self.last_search_thread_id = Some(tid.clone());
        let entry = self.entries.entry(tid).or_default();
        entry.search_source_key = Some((base_key, query, direction));
        entry.search_source_matches_fp = matches_fp;
    }

    pub fn get_highlighted(
        &self,
        key: &SearchHighlightCacheKey,
    ) -> Option<Arc<Vec<Line<'static>>>> {
        self.entries
            .get(&key.base_key.thread_id)
            .filter(|e| e.highlight_key.as_ref() == Some(key))
            .map(|e| Arc::clone(&e.highlighted_lines))
    }

    pub fn insert_highlighted(
        &mut self,
        key: SearchHighlightCacheKey,
        lines: Vec<Line<'static>>,
    ) -> Arc<Vec<Line<'static>>> {
        let arc = Arc::new(lines);
        let entry = self
            .entries
            .entry(key.base_key.thread_id.clone())
            .or_default();
        entry.highlight_key = Some(key);
        entry.highlighted_lines = Arc::clone(&arc);
        arc
    }
}

pub fn theme_fingerprint(palette: &ThemePalette) -> u64 {
    let mut h = DefaultHasher::new();
    palette.hash_tokens(&mut h);
    h.finish()
}

pub fn search_matches_fingerprint(matches: &[SearchMatch]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write_usize(matches.len());
    for m in matches {
        h.write_usize(m.line_index);
        h.write_usize(m.byte_start);
        h.write_usize(m.byte_end);
    }
    h.finish()
}

pub fn compute_transcript_cache_key(
    state: &App,
    display_thread_id: &str,
    inner_width: usize,
    truecolor: bool,
    now_ms: u64,
) -> TranscriptCacheKey {
    compute_transcript_cache_key_with_theme(
        state,
        &state.ui_prefs.theme_palette,
        display_thread_id,
        inner_width,
        truecolor,
        now_ms,
    )
}

fn hash_transcript_block(
    block: &TranscriptBlock,
    h: &mut DefaultHasher,
    running_hash: &mut DefaultHasher,
    has_running: &mut bool,
    now_ms: u64,
) {
    match block {
        TranscriptBlock::UserTurn {
            content,
            node_id,
            status,
        } => {
            h.write_u64(0);
            content.hash(h);
            node_id.as_deref().hash(h);
            (*status as u8).hash(h);
        }
        TranscriptBlock::AssistantMarkdown { content } => {
            h.write_u64(1);
            content.hash(h);
        }
        TranscriptBlock::ToolCall {
            id,
            tool_name,
            summary,
            output,
            completed,
            is_error,
            collapsed,
            started_at_ms,
            completed_at_ms,
            live_status,
        } => {
            h.write_u64(2);
            id.as_deref().hash(h);
            tool_name.hash(h);
            summary.as_deref().hash(h);
            output.hash(h);
            completed.hash(h);
            is_error.hash(h);
            collapsed.hash(h);
            started_at_ms.unwrap_or(u64::MAX).hash(h);
            completed_at_ms.unwrap_or(u64::MAX).hash(h);
            live_status.as_deref().hash(h);
            if !*completed {
                if let Some(start) = *started_at_ms {
                    *has_running = true;
                    let secs = if start == 0 {
                        0
                    } else {
                        now_ms.saturating_sub(start) / 1000
                    };
                    running_hash.write_u64(secs);
                }
            }
        }
        TranscriptBlock::ShellExecution {
            command,
            stdout,
            stderr,
            exit_code,
            collapsed,
        } => {
            h.write_u64(3);
            command.hash(h);
            stdout.hash(h);
            stderr.hash(h);
            exit_code.map_or(u64::MAX, |c| c as i64 as u64).hash(h);
            collapsed.hash(h);
        }
        TranscriptBlock::JoinNote { text } => {
            h.write_u64(4);
            text.hash(h);
        }
        TranscriptBlock::ErrorNotice { message } => {
            h.write_u64(5);
            message.hash(h);
        }
        TranscriptBlock::JoinLandmark {
            source,
            diff_stats,
            summary,
        } => {
            h.write_u64(6);
            source.hash(h);
            diff_stats.hash(h);
            summary.hash(h);
        }
        TranscriptBlock::TurnReceipt {
            elapsed_ms,
            tool_count,
            ctx_delta_tokens,
            billed_tokens,
        } => {
            h.write_u64(7);
            elapsed_ms.hash(h);
            tool_count.hash(h);
            ctx_delta_tokens.unwrap_or(u64::MAX).hash(h);
            billed_tokens.unwrap_or(u64::MAX).hash(h);
        }
        TranscriptBlock::TurnCancelled { reason, elapsed_ms } => {
            h.write_u64(8);
            reason.as_deref().hash(h);
            elapsed_ms.hash(h);
        }
    }
}

pub fn compute_transcript_cache_key_with_theme(
    state: &App,
    theme: &ThemePalette,
    display_thread_id: &str,
    inner_width: usize,
    truecolor: bool,
    now_ms: u64,
) -> TranscriptCacheKey {
    compute_transcript_cache_keys_with_theme(
        state,
        theme,
        display_thread_id,
        inner_width,
        truecolor,
        now_ms,
    )
    .0
}

pub(crate) fn compute_transcript_cache_keys_with_theme(
    state: &App,
    theme: &ThemePalette,
    display_thread_id: &str,
    inner_width: usize,
    truecolor: bool,
    now_ms: u64,
) -> (TranscriptCacheKey, Option<TranscriptPrefixKey>, bool) {
    let active_id = state.active_thread_id();
    let display_md: &str = if display_thread_id == active_id {
        &state.thread_store.active_transcript_md
    } else {
        state
            .thread_store
            .thread_transcripts
            .get(display_thread_id)
            .map(String::as_str)
            .unwrap_or("")
    };
    let use_blocks = state.has_synchronized_blocks(display_thread_id, display_md);
    let theme_fp = theme_fingerprint(theme);
    let show_turn_receipts = state.ui_prefs.chrome_visibility.show_turn_receipts;
    let mut h = DefaultHasher::new();

    if let Some(meta) = state.thread_store.thread_meta.get(display_thread_id) {
        if meta.kind != grein_core::ThreadKind::Group {
            if let Some(ref parent_id) = meta.parent_thread_id {
                let parent_is_group = state
                    .thread_store
                    .thread_meta
                    .get(parent_id)
                    .is_some_and(|pm| pm.kind == grein_core::ThreadKind::Group);
                true.hash(&mut h);
                parent_is_group.hash(&mut h);
                if !parent_is_group {
                    let parent_title = state
                        .thread_store
                        .threads
                        .iter()
                        .find(|t| t.id == *parent_id)
                        .map(|t| t.title.as_str())
                        .unwrap_or(parent_id.as_str());
                    parent_title.hash(&mut h);
                    meta.inherited_turn_count.hash(&mut h);
                }
            } else {
                false.hash(&mut h);
            }
        }
    }

    let mut blocks_count = 0usize;
    let mut running_tool_elapsed_sec: Option<u64> = None;
    let mut prefix_key: Option<TranscriptPrefixKey> = None;

    if use_blocks {
        if let Some(blocks) = state.thread_store.thread_blocks.get(display_thread_id) {
            blocks_count = blocks.blocks.len();
            let can_split = blocks.can_split_prefix_tail();
            let split = blocks_count.saturating_sub(1);
            let mut running_hash = DefaultHasher::new();
            let mut has_running = false;
            let mut prefix_fp: Option<u64> = None;
            let mut prefix_running: Option<u64> = None;

            for (idx, block) in blocks.blocks.iter().enumerate() {
                if can_split && idx == split {
                    prefix_fp = Some(h.finish());
                    prefix_running = has_running.then(|| running_hash.finish());
                }
                hash_transcript_block(block, &mut h, &mut running_hash, &mut has_running, now_ms);
            }
            if has_running {
                running_tool_elapsed_sec = Some(running_hash.finish());
            }
            if let Some(prefix_content_fp) = prefix_fp {
                prefix_key = Some(TranscriptPrefixKey {
                    thread_id: display_thread_id.to_string(),
                    inner_width,
                    truecolor,
                    theme_fp,
                    prefix_content_fp,
                    prefix_block_count: split,
                    show_turn_receipts,
                    running_tool_elapsed_sec: prefix_running,
                });
            }
        }
    } else {
        display_md.hash(&mut h);
    }

    let key = TranscriptCacheKey {
        thread_id: display_thread_id.to_string(),
        inner_width,
        truecolor,
        theme_fp,
        content_fp: h.finish(),
        content_len: display_md.len(),
        use_blocks,
        blocks_count,
        show_turn_receipts,
        running_tool_elapsed_sec,
    };
    (key, prefix_key, use_blocks)
}

pub fn format_done_toast(elapsed_ms: u64) -> String {
    if elapsed_ms < 60_000 {
        format!("✓ Done in {:.1}s", elapsed_ms as f64 / 1000.0)
    } else {
        let secs = elapsed_ms / 1000;
        if secs < 3600 {
            format!("✓ Done in {}m {:02}s", secs / 60, secs % 60)
        } else {
            format!("✓ Done in {}h {:02}m", secs / 3600, (secs % 3600) / 60)
        }
    }
}

pub(crate) fn ring_terminal_bell_if_tty() {
    use std::io::{IsTerminal, Write};
    if std::io::stdout().is_terminal() {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(b"\x07");
        let _ = stdout.flush();
    }
}

pub fn is_reconnect_timed_out(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    lower.contains("reconnect timed out") || lower.contains("/:reload to retry")
}

impl App {
    pub fn set_typed_notice(
        &mut self,
        kind: StatusNoticeKind,
        message: impl Into<String>,
        ttl: Option<Duration>,
    ) {
        let msg = message.into();
        let expires_at = ttl.map(|d| Instant::now() + d);
        self.toast.expires_at = expires_at;
        self.toast.toast_text = ttl.map(|_| msg.clone());
        self.toast.notice = Some(StatusNotice {
            kind,
            text: msg.clone(),
            expires_at,
        });
        self.interaction.status_notice = Some(msg);
    }

    pub fn set_error_notice(&mut self, message: impl Into<String>) {
        self.set_typed_notice(StatusNoticeKind::Error, message, None);
    }

    pub fn set_toast_notice(&mut self, message: impl Into<String>, ttl: Duration) {
        let msg = message.into();
        let kind = StatusNoticeKind::from_legacy_message(&msg);
        self.set_typed_notice(kind, msg, Some(ttl));
    }

    pub fn set_positive_toast(&mut self, message: impl Into<String>) {
        self.set_typed_notice(StatusNoticeKind::Success, message, Some(DEFAULT_TOAST_TTL));
    }

    pub fn set_persistent_notice(&mut self, message: impl Into<String>) {
        let msg = message.into();
        let kind = StatusNoticeKind::from_legacy_message(&msg);
        self.set_typed_notice(kind, msg, None);
    }

    pub fn clear_status_notice(&mut self) {
        self.toast.expires_at = None;
        self.toast.toast_text = None;
        self.toast.notice = None;
        self.interaction.status_notice = None;
    }

    pub fn status_notice(&self) -> Option<StatusNotice> {
        let text = self.interaction.status_notice.as_ref()?;
        if let Some(ref typed) = self.toast.notice {
            if &typed.text == text {
                return Some(typed.clone());
            }
        }
        Some(StatusNotice {
            kind: StatusNoticeKind::from_legacy_message(text),
            text: text.clone(),
            expires_at: self.toast.expires_at,
        })
    }

    pub fn expire_toast_if_needed(&mut self, now: Instant) -> bool {
        let Some(expires_at) = self.toast.expires_at else {
            return false;
        };
        if now < expires_at {
            return false;
        }
        self.toast.expires_at = None;
        let expected = self.toast.toast_text.take();
        if self.interaction.status_notice.as_ref() == expected.as_ref()
            && self.interaction.status_notice.is_some()
        {
            self.toast.notice = None;
            self.interaction.status_notice = None;
            true
        } else {
            self.toast.notice = None;
            false
        }
    }

    pub fn is_daemon_reconnecting(&self) -> bool {
        self.daemon_disconnected
            .as_deref()
            .is_some_and(|reason| !is_reconnect_timed_out(reason))
    }

    pub fn has_active_animation(&self) -> bool {
        self.is_daemon_reconnecting()
            || self.ui_prefs.stream_reveal.has_pending()
            || !self.thread_store.cancelling_threads.is_empty()
            || !self.thread_store.streaming_assistant_threads.is_empty()
            || self.thread_store.thread_statuses.values().any(|s| {
                matches!(
                    s.as_str(),
                    "streaming"
                        | "executing"
                        | "thinking"
                        | "connecting"
                        | "waiting"
                        | "cancelling"
                )
            })
            || self
                .thread_store
                .thread_active_tool
                .values()
                .any(Option::is_some)
            || self
                .thread_store
                .thread_active_tools
                .values()
                .any(|v| !v.is_empty())
            || self
                .thread_store
                .thread_thoughts
                .values()
                .any(|t| !t.is_empty())
            || self
                .thread_store
                .thread_subagents
                .values()
                .flatten()
                .any(|sa| matches!(sa.status, SubagentStatus::Running))
            || self.thread_store.thread_plans.values().flatten().any(|e| {
                matches!(
                    e.status,
                    PlanEntryStatus::InProgress | PlanEntryStatus::Pending
                )
            })
            || self.modals.session_picker().is_some_and(|p| p.loading)
            || self.modals.side_question().is_some_and(|sq| sq.streaming)
            || (self.is_snapshots_visible()
                && self
                    .interaction
                    .snapshots_timeline
                    .as_ref()
                    .is_some_and(|tl| tl.diff_loading.is_some() && !tl.diff_box_collapsed))
            || self
                .thread_store
                .thread_blocks
                .get(&self.thread_store.active_thread_id)
                .is_some_and(|b| {
                    b.blocks.iter().rev().any(|blk| {
                        matches!(
                            blk,
                            TranscriptBlock::ToolCall {
                                completed: false,
                                started_at_ms: Some(_),
                                ..
                            }
                        )
                    })
                })
    }
}

#[cfg(test)]
#[path = "render_cache_tests.rs"]
mod tests;
