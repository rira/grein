use std::time::Duration;

use crate::selection::SelectionPane;
use crate::transcript::{TranscriptBlock, UserTurnStatus};

use super::render_cache::StatusNoticeKind;
use super::types::{App, AppAction, FocusedPane};

const CANCEL_PREVIEW_MAX_CHARS: usize = 32;
const CANCEL_NOTICE_TTL: Duration = Duration::from_secs(10);

pub(crate) fn truncate_preview_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = normalized.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

impl App {
    pub fn has_focused_copyable_selection(&self) -> bool {
        let Some(sel) = self
            .interaction
            .pane_selection
            .as_ref()
            .filter(|s| s.is_copyable())
        else {
            return false;
        };
        if sel.pane == SelectionPane::SideQuestion {
            return self.modals.side_question().is_some();
        }
        if self.split.is_split() {
            if self.interaction.focused_pane == FocusedPane::Tree {
                let stage_slot = self.split.stage_slot_id();
                if self
                    .split
                    .selection_slot
                    .is_some_and(|slot| slot != stage_slot)
                {
                    return false;
                }
                if self.is_worktree_diff_preview() {
                    return sel.pane == SelectionPane::WorktreeDiff;
                }
                if self.interaction.inspected_subagent.is_some() {
                    return sel.pane == SelectionPane::SubagentInspector;
                }
                if matches!(
                    sel.pane,
                    SelectionPane::WorktreeDiff | SelectionPane::SubagentInspector
                ) {
                    return false;
                }
                let expected_tid = self.selected_tree_thread_info().0;
                return sel
                    .thread_id
                    .as_deref()
                    .is_none_or(|tid| tid == expected_tid);
            }
            if self
                .split
                .selection_slot
                .is_some_and(|slot| slot != self.split.focused_pane)
            {
                return false;
            }
            if sel.pane == SelectionPane::WorktreeDiff {
                return false;
            }
            if sel.pane == SelectionPane::SubagentInspector {
                return self.interaction.focused_pane == FocusedPane::Transcript
                    && self.interaction.inspected_subagent.is_some()
                    && self.split.is_stage_focused();
            }
            if self.interaction.focused_pane == FocusedPane::Terminal
                && sel.pane != SelectionPane::Terminal
            {
                return false;
            }
            if self.interaction.focused_pane == FocusedPane::Composer
                && sel.pane != SelectionPane::Transcript
            {
                return false;
            }
            return sel
                .thread_id
                .as_deref()
                .is_none_or(|tid| tid == self.thread_store.active_thread_id);
        }

        match self.interaction.focused_pane {
            FocusedPane::Tree => {
                if self.is_worktree_diff_preview() {
                    sel.pane == SelectionPane::WorktreeDiff
                } else if self.interaction.inspected_subagent.is_some() {
                    sel.pane == SelectionPane::SubagentInspector
                } else if matches!(
                    sel.pane,
                    SelectionPane::WorktreeDiff | SelectionPane::SubagentInspector
                ) {
                    false
                } else {
                    let expected_tid = self.selected_tree_thread_info().0;
                    sel.thread_id
                        .as_deref()
                        .is_none_or(|tid| tid == expected_tid)
                }
            }
            FocusedPane::Composer => {
                sel.pane == SelectionPane::Transcript
                    && sel
                        .thread_id
                        .as_deref()
                        .is_none_or(|tid| tid == self.thread_store.active_thread_id)
            }
            FocusedPane::Transcript => {
                if self.interaction.inspected_subagent.is_some() {
                    sel.pane == SelectionPane::SubagentInspector
                } else {
                    sel.pane == SelectionPane::Transcript
                        && sel
                            .thread_id
                            .as_deref()
                            .is_none_or(|tid| tid == self.thread_store.active_thread_id)
                }
            }
            FocusedPane::Terminal => {
                sel.pane == SelectionPane::Terminal
                    && sel
                        .thread_id
                        .as_deref()
                        .is_none_or(|tid| tid == self.thread_store.active_thread_id)
            }
        }
    }

    pub(crate) fn active_turn_preview(&self, thread_id: &str, max_chars: usize) -> Option<String> {
        let raw = self
            .thread_store
            .thread_blocks
            .get(thread_id)
            .and_then(|tb| {
                tb.blocks.iter().rev().find_map(|b| match b {
                    TranscriptBlock::UserTurn {
                        content,
                        status: UserTurnStatus::Active,
                        ..
                    } if !content.trim().is_empty() => Some(content.as_str()),
                    _ => None,
                })
            })
            .or_else(|| {
                (thread_id == self.thread_store.active_thread_id)
                    .then_some(self.composer.last_submitted_prompt.as_deref())
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
            })?;
        let preview = truncate_preview_text(raw, max_chars);
        (!preview.is_empty()).then_some(preview)
    }

    pub(crate) fn format_cancel_scope(&self, thread_id: &str) -> String {
        let title = self.display_title_for(thread_id, thread_id);
        if self.split.is_split() {
            let slot = self
                .split
                .slot_for_thread(thread_id)
                .unwrap_or(self.split.focused_pane);
            let slot_tag = if slot == self.split.stage_slot_id() {
                "Stage".to_string()
            } else {
                format!("Slot #{}", slot.number())
            };
            format!("{slot_tag} · {title}")
        } else {
            title
        }
    }

    pub(crate) fn initiate_active_turn_cancel(&mut self) {
        let tid = self.thread_store.active_thread_id.clone();
        let preview = self
            .active_turn_preview(&tid, CANCEL_PREVIEW_MAX_CHARS)
            .unwrap_or_else(|| "active turn".to_string());
        let scope = self.format_cancel_scope(&tid);
        self.thread_store
            .cancelling_threads
            .insert(tid.clone(), preview.clone());
        self.set_typed_notice(
            StatusNoticeKind::Warning,
            format!("Cancelling [{scope}]: \"{preview}\""),
            Some(CANCEL_NOTICE_TTL),
        );
        if self
            .thread_store
            .thread_queued_turns
            .get(&tid)
            .is_some_and(|q| !q.is_empty())
        {
            self.thread_store.thread_queue_paused.insert(tid.clone());
        }
        self.pending_actions
            .push_back(AppAction::CancelTurn { thread_id: tid });
    }

    pub(crate) fn clear_cancelling_notice_for(&mut self, thread_id: &str, preview: Option<&str>) {
        let Some(notice) = self.interaction.status_notice.as_deref() else {
            return;
        };
        if !notice.starts_with("Cancelling") {
            return;
        }
        let title = self.display_title_for(thread_id, thread_id);
        let matches_thread = preview.is_some_and(|p| notice.contains(&format!("\"{p}\"")))
            || notice.contains(&format!("[{title}]"))
            || notice.contains(&format!("· {title}]"))
            || (thread_id == self.thread_store.active_thread_id
                && notice == "Cancelling active turn...");
        if matches_thread {
            self.clear_status_notice();
        }
    }
}
