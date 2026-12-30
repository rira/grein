use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use super::types::{App, FocusedPane};

pub const DEFAULT_COPY_FLASH_TTL: Duration = Duration::from_millis(150);
pub const INBOX_NOTIFY_COOLDOWN: Duration = Duration::from_secs(5);
pub const MAX_NOTIFIED_INBOX_IDS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreadBadge {
    Completed,
    Attention,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyFlashState {
    pub pane: FocusedPane,
    pub slot_id: Option<crate::split::SlotId>,
    pub expires_at: Instant,
    pub border_only: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnMetricsTracker {
    pub active_tool_ids: HashMap<String, HashSet<String>>,
    pub turn_tool_ids: HashMap<String, HashSet<String>>,
    pub unnamed_tool_counts: HashMap<String, usize>,
    pub start_ctx_tokens: HashMap<String, u64>,
    pub has_assistant_output: HashSet<String>,
}

impl TurnMetricsTracker {
    pub fn clear(&mut self) {
        self.active_tool_ids.clear();
        self.turn_tool_ids.clear();
        self.unnamed_tool_counts.clear();
        self.start_ctx_tokens.clear();
        self.has_assistant_output.clear();
    }

    pub fn clear_thread(&mut self, thread_id: &str) {
        self.active_tool_ids.remove(thread_id);
        self.turn_tool_ids.remove(thread_id);
        self.unnamed_tool_counts.remove(thread_id);
        self.start_ctx_tokens.remove(thread_id);
        self.has_assistant_output.remove(thread_id);
    }

    pub fn record_assistant_output(&mut self, thread_id: &str) {
        self.has_assistant_output.insert(thread_id.to_string());
    }

    pub fn record_tool_started(&mut self, thread_id: &str, tool_id: &str) {
        self.active_tool_ids
            .entry(thread_id.to_string())
            .or_default()
            .insert(tool_id.to_string());
        self.turn_tool_ids
            .entry(thread_id.to_string())
            .or_default()
            .insert(tool_id.to_string());
    }

    pub fn record_unnamed_tool_started(&mut self, thread_id: &str) {
        *self
            .unnamed_tool_counts
            .entry(thread_id.to_string())
            .or_insert(0) += 1;
    }

    pub fn record_tool_finished(&mut self, thread_id: &str, tool_id: &str) {
        if let Some(ids) = self.active_tool_ids.get_mut(thread_id) {
            ids.remove(tool_id);
            if ids.is_empty() {
                self.active_tool_ids.remove(thread_id);
            }
        }
    }

    pub fn record_turn_start_ctx(&mut self, thread_id: &str, used_tokens: u64) {
        self.start_ctx_tokens
            .entry(thread_id.to_string())
            .or_insert(used_tokens);
    }

    pub fn finish_turn(&mut self, thread_id: &str) -> (usize, Option<u64>, bool) {
        self.active_tool_ids.remove(thread_id);
        let id_count = self
            .turn_tool_ids
            .remove(thread_id)
            .map_or(0, |ids| ids.len());
        let unnamed = self.unnamed_tool_counts.remove(thread_id).unwrap_or(0);
        let total_tools = id_count + unnamed;
        let start_ctx = self.start_ctx_tokens.remove(thread_id);
        let has_assistant = self.has_assistant_output.remove(thread_id);
        (total_tools, start_ctx, has_assistant || total_tools > 0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DopamineState {
    pub unread_badges: HashMap<String, UnreadBadge>,
    pub copy_flash: Option<CopyFlashState>,
    pub desktop_notifications: bool,
    pub turn_metrics: TurnMetricsTracker,
    pub notified_inbox_ids: HashSet<String>,
    pub notified_inbox_order: VecDeque<String>,
    pub last_inbox_notify_at: Option<Instant>,
}

pub(crate) fn write_terminal_escape_if_tty(seq: &str) {
    if !seq.is_empty() && std::io::stdout().is_terminal() {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(seq.as_bytes());
        let _ = stdout.flush();
    }
}

impl App {
    pub fn mark_unread_badge(&mut self, thread_id: &str, badge: UnreadBadge) {
        if thread_id.is_empty() || thread_id == self.thread_store.active_thread_id {
            return;
        }
        match self.dopamine.unread_badges.get(thread_id).copied() {
            Some(UnreadBadge::Attention) if badge == UnreadBadge::Completed => {}
            _ => {
                self.dopamine
                    .unread_badges
                    .insert(thread_id.to_string(), badge);
            }
        }
    }

    pub fn clear_unread_badge(&mut self, thread_id: &str) {
        self.dopamine.unread_badges.remove(thread_id);
    }

    pub fn thread_has_pending_permission(&self, thread_id: &str) -> bool {
        self.modals.has_permission_for_thread(thread_id)
    }

    pub fn effective_unread_badge(&self, thread_id: &str) -> Option<UnreadBadge> {
        if self.thread_has_pending_permission(thread_id)
            || self.dopamine.unread_badges.get(thread_id) == Some(&UnreadBadge::Attention)
        {
            Some(UnreadBadge::Attention)
        } else if self.dopamine.unread_badges.get(thread_id) == Some(&UnreadBadge::Completed) {
            Some(UnreadBadge::Completed)
        } else {
            None
        }
    }

    pub(crate) fn unread_badge_display(
        &self,
        thread_id: &str,
    ) -> Option<(&'static str, Color, bool)> {
        let theme = &self.ui_prefs.theme_palette;
        match self.effective_unread_badge(thread_id)? {
            UnreadBadge::Attention => Some((" !", theme.error, true)),
            UnreadBadge::Completed => Some((" ✓", theme.success, false)),
        }
    }

    pub(crate) fn unread_badge_span(
        &self,
        thread_id: &str,
        bg: Option<Color>,
    ) -> Option<Span<'static>> {
        let (glyph, color, bold) = self.unread_badge_display(thread_id)?;
        let mut style = Style::default().fg(color);
        if let Some(bg_color) = bg {
            style = style.bg(bg_color);
        }
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        Some(Span::styled(glyph, style))
    }

    pub(crate) fn unread_badge_width(&self, thread_id: &str) -> usize {
        if self.effective_unread_badge(thread_id).is_some() {
            2
        } else {
            0
        }
    }

    pub fn trigger_copy_flash(&mut self, pane: FocusedPane, border_only: bool) {
        self.trigger_copy_flash_for_slot(pane, None, border_only);
    }

    pub fn trigger_copy_flash_for_slot(
        &mut self,
        pane: FocusedPane,
        slot_id: Option<crate::split::SlotId>,
        border_only: bool,
    ) {
        self.dopamine.copy_flash = Some(CopyFlashState {
            pane,
            slot_id,
            expires_at: Instant::now() + DEFAULT_COPY_FLASH_TTL,
            border_only,
        });
    }

    pub fn clear_copy_flash(&mut self) {
        self.dopamine.copy_flash = None;
    }

    pub fn expire_copy_flash_if_needed(&mut self, now: Instant) -> bool {
        let Some(ref flash) = self.dopamine.copy_flash else {
            return false;
        };
        if now < flash.expires_at {
            return false;
        }
        self.dopamine.copy_flash = None;
        true
    }
}
