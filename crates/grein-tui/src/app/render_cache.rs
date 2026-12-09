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

pub const DEFAULT_TOAST_TTL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToastState {
    pub expires_at: Option<Instant>,
    pub toast_text: Option<String>,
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
    search_source_key: Option<(TranscriptCacheKey, String, SearchDirection)>,
    search_source_matches_len: usize,
    highlight_key: Option<SearchHighlightCacheKey>,
    highlighted_lines: Arc<Vec<Line<'static>>>,
}

#[derive(Debug, Clone, Default)]
pub struct TranscriptRenderCache {
    entries: HashMap<String, ThreadRenderCacheEntry>,
    order: Vec<String>,
    hits: u64,
    misses: u64,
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

    pub fn invalidate(&mut self) {
        self.entries.clear();
        self.order.clear();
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

    pub fn insert_base(
        &mut self,
        key: TranscriptCacheKey,
        lines: Vec<Line<'static>>,
        meta: Vec<LineMeta>,
    ) -> CachedTranscriptPair {
        self.misses = self.misses.saturating_add(1);
        let tid = key.thread_id.clone();
        let lines_arc = Arc::new(lines);
        let meta_arc = Arc::new(meta);
        self.entries.insert(
            tid.clone(),
            ThreadRenderCacheEntry {
                base_key: Some(key),
                base_lines: Arc::clone(&lines_arc),
                base_meta: Arc::clone(&meta_arc),
                search_source_key: None,
                search_source_matches_len: 0,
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
        current_matches_len: usize,
    ) -> bool {
        self.entries.get(&base_key.thread_id).is_some_and(|e| {
            e.search_source_key
                .as_ref()
                .is_some_and(|(k, q, d)| k == base_key && q == query && *d == direction)
                && e.search_source_matches_len == current_matches_len
        })
    }

    pub fn record_search_computed(
        &mut self,
        base_key: TranscriptCacheKey,
        query: String,
        direction: SearchDirection,
        matches_len: usize,
    ) {
        let entry = self.entries.entry(base_key.thread_id.clone()).or_default();
        entry.search_source_key = Some((base_key, query, direction));
        entry.search_source_matches_len = matches_len;
    }

    pub fn get_highlighted(&self, key: &SearchHighlightCacheKey) -> Option<Arc<Vec<Line<'static>>>> {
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
    for c in [
        palette.bg,
        palette.panel_bg,
        palette.status_bar_bg,
        palette.selection_bg,
        palette.selection_fg,
        palette.selection_bar,
        palette.border_focused,
        palette.border_unfocused,
        palette.table_border,
        palette.table_header,
        palette.heading,
        palette.text,
        palette.user_text,
        palette.inline_code,
        palette.inline_code_bg,
        palette.code_comment,
        palette.muted,
        palette.ghost_text,
        palette.accent,
        palette.accent_secondary,
        palette.user_accent,
        palette.dirty,
        palette.success,
        palette.error,
        palette.warning,
        palette.diff_add,
        palette.diff_del,
        palette.diff_hunk,
        palette.pill_write_bg,
        palette.pill_write_fg,
        palette.pill_manage_bg,
        palette.pill_manage_fg,
    ] {
        c.hash(&mut h);
    }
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
    let active_id = state.active_thread_id();
    let display_md: &str = if display_thread_id == active_id {
        &state.active_transcript_md
    } else {
        state
            .thread_transcripts
            .get(display_thread_id)
            .map(String::as_str)
            .unwrap_or("")
    };
    let use_blocks = state.has_synchronized_blocks(display_thread_id, display_md);
    let mut h = DefaultHasher::new();

    if let Some(meta) = state.thread_meta.get(display_thread_id) {
        if meta.kind != grein_core::ThreadKind::Group {
            if let Some(ref parent_id) = meta.parent_thread_id {
                let parent_is_group = state
                    .thread_meta
                    .get(parent_id)
                    .is_some_and(|pm| pm.kind == grein_core::ThreadKind::Group);
                true.hash(&mut h);
                parent_is_group.hash(&mut h);
                if !parent_is_group {
                    let parent_title = state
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

    if use_blocks {
        if let Some(blocks) = state.thread_blocks.get(display_thread_id) {
            blocks_count = blocks.blocks.len();
            let mut running_hash = DefaultHasher::new();
            let mut has_running = false;
            for block in &blocks.blocks {
                match block {
                    TranscriptBlock::UserTurn { content } => {
                        h.write_u64(0);
                        content.hash(&mut h);
                    }
                    TranscriptBlock::AssistantMarkdown { content } => {
                        h.write_u64(1);
                        content.hash(&mut h);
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
                        id.as_deref().hash(&mut h);
                        tool_name.hash(&mut h);
                        summary.as_deref().hash(&mut h);
                        output.hash(&mut h);
                        completed.hash(&mut h);
                        is_error.hash(&mut h);
                        collapsed.hash(&mut h);
                        started_at_ms.unwrap_or(u64::MAX).hash(&mut h);
                        completed_at_ms.unwrap_or(u64::MAX).hash(&mut h);
                        live_status.as_deref().hash(&mut h);
                        if !*completed {
                            if let Some(start) = *started_at_ms {
                                has_running = true;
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
                        command.hash(&mut h);
                        stdout.hash(&mut h);
                        stderr.hash(&mut h);
                        exit_code.map_or(u64::MAX, |c| c as i64 as u64).hash(&mut h);
                        collapsed.hash(&mut h);
                    }
                    TranscriptBlock::JoinNote { text } => {
                        h.write_u64(4);
                        text.hash(&mut h);
                    }
                    TranscriptBlock::ErrorNotice { message } => {
                        h.write_u64(5);
                        message.hash(&mut h);
                    }
                    TranscriptBlock::JoinLandmark {
                        source,
                        diff_stats,
                        summary,
                    } => {
                        h.write_u64(6);
                        source.hash(&mut h);
                        diff_stats.hash(&mut h);
                        summary.hash(&mut h);
                    }
                    TranscriptBlock::TurnReceipt {
                        elapsed_ms,
                        tool_count,
                        ctx_delta_tokens,
                        billed_tokens,
                    } => {
                        h.write_u64(7);
                        elapsed_ms.hash(&mut h);
                        tool_count.hash(&mut h);
                        ctx_delta_tokens.unwrap_or(u64::MAX).hash(&mut h);
                        billed_tokens.unwrap_or(u64::MAX).hash(&mut h);
                    }
                }
            }
            if has_running {
                running_tool_elapsed_sec = Some(running_hash.finish());
            }
        }
    } else {
        display_md.hash(&mut h);
    }

    TranscriptCacheKey {
        thread_id: display_thread_id.to_string(),
        inner_width,
        truecolor,
        theme_fp: theme_fingerprint(&state.theme_palette),
        content_fp: h.finish(),
        content_len: display_md.len(),
        use_blocks,
        blocks_count,
        show_turn_receipts: state.chrome_visibility.show_turn_receipts,
        running_tool_elapsed_sec,
    }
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

impl App {
    pub fn set_toast_notice(&mut self, message: impl Into<String>, ttl: Duration) {
        let msg = message.into();
        self.toast.expires_at = Some(Instant::now() + ttl);
        self.toast.toast_text = Some(msg.clone());
        self.status_notice = Some(msg);
    }

    pub fn set_positive_toast(&mut self, message: impl Into<String>) {
        self.set_toast_notice(message, DEFAULT_TOAST_TTL);
    }

    pub fn set_persistent_notice(&mut self, message: impl Into<String>) {
        self.toast.expires_at = None;
        self.toast.toast_text = None;
        self.status_notice = Some(message.into());
    }

    pub fn clear_status_notice(&mut self) {
        self.toast.expires_at = None;
        self.toast.toast_text = None;
        self.status_notice = None;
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
        if self.status_notice.as_ref() == expected.as_ref() && self.status_notice.is_some() {
            self.status_notice = None;
            true
        } else {
            false
        }
    }

    pub fn has_active_animation(&self) -> bool {
        self.thread_statuses
            .values()
            .any(|s| matches!(s.as_str(), "streaming" | "executing" | "thinking"))
            || self.thread_active_tool.values().any(Option::is_some)
            || self.thread_active_tools.values().any(|v| !v.is_empty())
            || self.thread_thoughts.values().any(|t| !t.is_empty())
            || self
                .thread_subagents
                .values()
                .flatten()
                .any(|sa| matches!(sa.status, SubagentStatus::Running))
            || self.thread_plans.values().flatten().any(|e| {
                matches!(
                    e.status,
                    PlanEntryStatus::InProgress | PlanEntryStatus::Pending
                )
            })
            || self.session_picker.as_ref().is_some_and(|p| p.loading)
            || self.thread_blocks.get(&self.active_thread_id).is_some_and(|b| {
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
