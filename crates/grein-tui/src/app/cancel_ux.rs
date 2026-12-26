use std::time::Duration;

use unicode_width::UnicodeWidthChar;

use crate::selection::SelectionPane;
use crate::transcript::{TranscriptBlock, UserTurnStatus};

use super::render_cache::StatusNoticeKind;
use super::types::{App, AppAction, FocusedPane};

const CANCEL_PREVIEW_MAX_CHARS: usize = 32;
const CANCEL_NOTICE_TTL: Duration = Duration::from_secs(10);

pub(crate) fn truncate_preview_text(raw: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if crate::markdown::str_display_width(&normalized) <= max_width {
        return normalized;
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let limit = max_width - 1;
    let mut out = String::new();
    let mut rest = normalized.as_str();
    let mut used = 0usize;
    while !rest.is_empty() {
        let glen = crate::markdown::next_grapheme_len(rest);
        let grapheme = &rest[..glen];
        let gw = crate::markdown::str_display_width(grapheme).max(
            grapheme
                .chars()
                .map(|ch| UnicodeWidthChar::width(ch).unwrap_or(0))
                .sum(),
        );
        if used + gw > limit {
            break;
        }
        out.push_str(grapheme);
        used += crate::markdown::str_display_width(grapheme);
        rest = &rest[glen..];
    }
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
                if self.interaction.trace_inspector.is_some() {
                    return sel.pane == SelectionPane::TraceInspector;
                }
                if matches!(
                    sel.pane,
                    SelectionPane::WorktreeDiff
                        | SelectionPane::SubagentInspector
                        | SelectionPane::TraceInspector
                ) {
                    return false;
                }
                let Some(expected_tid) = self
                    .stage_override_preview_id()
                    .or(self.split.active_stage.as_deref())
                else {
                    return false;
                };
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
            if sel.pane == SelectionPane::TraceInspector {
                return self.interaction.focused_pane == FocusedPane::Transcript
                    && self.interaction.trace_inspector.is_some()
                    && self.split.is_stage_focused();
            }
            if self.interaction.focused_pane == FocusedPane::Transcript
                && (self.is_focused_subagent_inspector_active()
                    || self.is_focused_trace_inspector_active())
            {
                return false;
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

        if self.interaction.focused_pane != FocusedPane::Tree
            && self.is_focused_subagent_inspector_active()
        {
            return sel.pane == SelectionPane::SubagentInspector;
        }
        if self.interaction.focused_pane != FocusedPane::Tree
            && self.is_focused_trace_inspector_active()
        {
            return sel.pane == SelectionPane::TraceInspector;
        }

        match self.interaction.focused_pane {
            FocusedPane::Tree => {
                if self.is_worktree_diff_preview() {
                    sel.pane == SelectionPane::WorktreeDiff
                } else if self.interaction.inspected_subagent.is_some() {
                    sel.pane == SelectionPane::SubagentInspector
                } else if self.interaction.trace_inspector.is_some() {
                    sel.pane == SelectionPane::TraceInspector
                } else if matches!(
                    sel.pane,
                    SelectionPane::WorktreeDiff
                        | SelectionPane::SubagentInspector
                        | SelectionPane::TraceInspector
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
                } else if self.interaction.trace_inspector.is_some() {
                    sel.pane == SelectionPane::TraceInspector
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

    pub(crate) fn is_cancelling_notice_for(&self, thread_id: &str, preview: Option<&str>) -> bool {
        let Some(notice) = self.interaction.status_notice.as_deref() else {
            return false;
        };
        if !notice.starts_with("Cancelling") {
            return false;
        }
        let title = self.display_title_for(thread_id, thread_id);
        if notice.contains(&format!("[{title}]"))
            || notice.contains(&format!("· {title}]"))
            || (thread_id == self.thread_store.active_thread_id
                && notice == "Cancelling active turn...")
        {
            return true;
        }
        // Only fall back to preview substring when no scope bracket matched another thread.
        !notice.contains('[') && preview.is_some_and(|p| notice.contains(&format!("\"{p}\"")))
    }

    pub(crate) fn clear_cancelling_notice_for(&mut self, thread_id: &str, preview: Option<&str>) {
        if self.is_cancelling_notice_for(thread_id, preview) {
            self.clear_status_notice();
        }
    }

    pub(crate) fn clear_stale_cancelling_for_status(&mut self, thread_id: &str, status: &str) {
        if matches!(status, "idle" | "error") {
            let removed = self.thread_store.cancelling_threads.remove(thread_id);
            if removed.is_some() {
                self.clear_cancelling_notice_for(thread_id, removed.as_deref());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ThreadItem, ThreadStore};
    use crate::selection::PaneSelection;
    use crate::split::{SlotAssignment, SplitLayout};

    fn copyable_selection(pane: SelectionPane, thread_id: Option<&str>) -> PaneSelection {
        PaneSelection {
            pane,
            thread_id: thread_id.map(str::to_string),
            anchor: (0, 0),
            focus: (0, 5),
            dragging: false,
            drag_moved: true,
            press_pos: None,
            cell_cols: None,
            selected_text: None,
        }
    }

    #[test]
    fn unsplit_subagent_inspector_allows_copy_regardless_of_focused_pane() {
        let mut app = App {
            thread_store: ThreadStore {
                active_thread_id: "a1".to_string(),
                threads: vec![ThreadItem {
                    id: "a1".to_string(),
                    title: "One".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        app.interaction.inspected_subagent = Some(("a1".to_string(), "sa-1".to_string()));
        app.interaction.pane_selection =
            Some(copyable_selection(SelectionPane::SubagentInspector, None));

        for pane in [
            FocusedPane::Composer,
            FocusedPane::Terminal,
            FocusedPane::Transcript,
            FocusedPane::Tree,
        ] {
            app.interaction.focused_pane = pane;
            assert!(
                app.has_focused_copyable_selection(),
                "unsplit SubagentInspector selection must be copyable when focused on {pane:?}"
            );
        }

        app.interaction.pane_selection =
            Some(copyable_selection(SelectionPane::Transcript, Some("a1")));
        app.interaction.focused_pane = FocusedPane::Composer;
        assert!(
            !app.has_focused_copyable_selection(),
            "Transcript selection must not match while single-pane SubagentInspector is active"
        );
    }

    #[test]
    fn split_tree_focus_selection_matches_stage_not_pinned_cursor() {
        let mut app = App {
            thread_store: ThreadStore {
                active_thread_id: "a2".to_string(),
                threads: vec![
                    ThreadItem {
                        id: "a1".to_string(),
                        title: "Pinned".to_string(),
                        custom_name: None,
                        anchors: Vec::new(),
                    },
                    ThreadItem {
                        id: "a2".to_string(),
                        title: "Stage".to_string(),
                        custom_name: None,
                        anchors: Vec::new(),
                    },
                    ThreadItem {
                        id: "a3".to_string(),
                        title: "Preview".to_string(),
                        custom_name: None,
                        anchors: Vec::new(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        crate::runner::rebuild_tree_nodes(&mut app);
        let select_thread = |app: &mut App, tid: &str| {
            let idx = app
                .thread_store
                .tree
                .nodes
                .iter()
                .position(|n| matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == tid))
                .expect("thread node");
            app.thread_store.tree.select_index(idx);
        };
        app.split
            .pin_with_assignment(
                "a1",
                SlotAssignment {
                    layout: SplitLayout::TwoEqual,
                    pin_slot: 0,
                    stage_slot: 1,
                },
            )
            .unwrap();
        app.split.active_stage = Some("a2".to_string());
        app.interaction.focused_pane = FocusedPane::Tree;

        // Cursor on pinned a1: stage_override_preview_id() is None, Stage displays active_stage a2
        select_thread(&mut app, "a1");
        app.split.selection_slot = Some(app.split.stage_slot_id());
        app.interaction.pane_selection =
            Some(copyable_selection(SelectionPane::Transcript, Some("a1")));
        assert!(
            !app.has_focused_copyable_selection(),
            "pinned cursor thread a1 must not match Stage selection while Stage shows a2"
        );
        app.interaction.pane_selection =
            Some(copyable_selection(SelectionPane::Transcript, Some("a2")));
        assert!(
            app.has_focused_copyable_selection(),
            "active_stage a2 must match Stage selection when cursor is on pinned a1"
        );

        // Cursor on unpinned a3: stage_override_preview_id() is Some("a3")
        select_thread(&mut app, "a3");
        app.interaction.pane_selection =
            Some(copyable_selection(SelectionPane::Transcript, Some("a3")));
        assert!(app.has_focused_copyable_selection());
        app.interaction.pane_selection =
            Some(copyable_selection(SelectionPane::Transcript, Some("a2")));
        assert!(!app.has_focused_copyable_selection());
    }

    #[test]
    fn truncate_preview_text_respects_unicode_display_width() {
        let cjk = truncate_preview_text("你好世界你好世界", 8);
        assert!(
            crate::markdown::str_display_width(&cjk) <= 8,
            "CJK width exceeded budget: {cjk:?}"
        );
        assert!(cjk.ends_with('…'), "{cjk:?}");

        let emoji = truncate_preview_text("🚀🔥✨🎉🦀🌟", 7);
        assert!(
            crate::markdown::str_display_width(&emoji) <= 7,
            "emoji width exceeded budget: {emoji:?}"
        );
        assert!(emoji.ends_with('…'), "{emoji:?}");

        assert_eq!(truncate_preview_text("你好", 4), "你好");
        assert_eq!(truncate_preview_text("你好", 1), "…");
    }
}
