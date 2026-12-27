use crate::engine_port::PtyScreenSnapshot;
use crate::search::SearchDirection;
use crate::selection::PaneSelection;
use crate::transcript::{
    extract_last_fenced_code_block, ThreadTranscript, TranscriptBlock, TranscriptViewport,
};

use super::types::{App, AppAction, FocusedPane, SidebarView};

#[derive(Debug, Clone, Copy)]
pub(super) enum TranscriptScroll {
    Up(usize),
    Down(usize),
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyMode {
    LastReply,
    CodeBlock,
    All,
}

fn extract_last_assistant_md(md: &str) -> Option<String> {
    let mut last_start: Option<usize> = None;
    for marker in ["## Agent (agy)\n", "## Assistant\n"] {
        if let Some(idx) = md.rfind(marker) {
            let start = idx + marker.len();
            if last_start.is_none_or(|prev| start > prev) {
                last_start = Some(start);
            }
        }
    }
    if let Some(start) = last_start {
        let tail = &md[start..];
        let end = tail
            .find("\n# User: ")
            .or_else(|| tail.find("\n$ "))
            .unwrap_or(tail.len());
        let body = tail[..end].trim();
        if !body.is_empty() {
            return Some(body.to_string());
        }
    }
    let trimmed = md.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

impl App {
    fn default_viewport_for(&self, thread_id: &str) -> TranscriptViewport {
        if self.is_group_thread(thread_id) {
            TranscriptViewport {
                auto_scroll: false,
                ..TranscriptViewport::default()
            }
        } else {
            TranscriptViewport::default()
        }
    }

    pub fn transcript_viewport(&self, thread_id: &str) -> TranscriptViewport {
        self.thread_store
            .thread_viewports
            .get(thread_id)
            .copied()
            .unwrap_or_else(|| self.default_viewport_for(thread_id))
    }

    pub fn transcript_viewport_mut(&mut self, thread_id: &str) -> &mut TranscriptViewport {
        let default = self.default_viewport_for(thread_id);
        self.thread_store
            .thread_viewports
            .entry(thread_id.to_string())
            .or_insert(default)
    }

    pub fn active_transcript_scroll_offset(&self) -> usize {
        self.transcript_viewport(&self.thread_store.active_thread_id)
            .scroll_offset()
    }

    pub(super) fn transcript_scroll_target_id(&self) -> String {
        if self.interaction.focused_pane == FocusedPane::Tree
            && self.worktree_panel.sidebar_view == SidebarView::Grein
        {
            self.selected_tree_thread_info().0
        } else {
            self.thread_store.active_thread_id.clone()
        }
    }

    pub(super) fn half_page_scroll_lines(&self) -> usize {
        if self.interaction.transcript_viewport_height > 0 {
            (self.interaction.transcript_viewport_height as usize / 2).max(1)
        } else {
            10
        }
    }

    pub(super) fn full_page_scroll_lines(&self) -> usize {
        if self.interaction.transcript_viewport_height > 0 {
            self.interaction.transcript_viewport_height as usize
        } else {
            20
        }
    }

    pub(super) fn scroll_manage_preview(&mut self, forward: bool, lines: usize) {
        if self.worktree_panel.sidebar_view == SidebarView::Worktrees {
            if forward {
                self.worktree_panel.worktree_diff_scroll = self
                    .worktree_panel
                    .worktree_diff_scroll
                    .saturating_add(lines)
                    .min(self.worktree_panel.worktree_diff_max_scroll);
            } else {
                self.worktree_panel.worktree_diff_scroll = self
                    .worktree_panel
                    .worktree_diff_scroll
                    .saturating_sub(lines);
            }
            return;
        }
        if self.interaction.inspected_subagent.is_some() {
            if forward {
                self.scroll_subagent_inspector_down(lines);
            } else {
                self.scroll_subagent_inspector_up(lines);
            }
            return;
        }
        if self.interaction.control_tower.is_some() {
            if forward {
                self.scroll_control_tower_down(lines);
            } else {
                self.scroll_control_tower_up(lines);
            }
            return;
        }
        if self.interaction.race_scorecard.is_some() {
            if forward {
                self.scroll_race_scorecard_down(lines);
            } else {
                self.scroll_race_scorecard_up(lines);
            }
            return;
        }
        if self.interaction.snapshots_timeline.is_some() {
            if forward {
                self.scroll_snapshots_timeline_down(lines);
            } else {
                self.scroll_snapshots_timeline_up(lines);
            }
            return;
        }
        if self.interaction.trace_inspector.is_some() {
            if forward {
                self.scroll_trace_inspector_down(lines);
            } else {
                self.scroll_trace_inspector_up(lines);
            }
            return;
        }
        let target_id = self.transcript_scroll_target_id();
        if self.is_group_thread(&target_id) {
            let action = if forward {
                TranscriptScroll::Down(lines)
            } else {
                TranscriptScroll::Up(lines)
            };
            self.scroll_target_transcript(action);
            return;
        }
        if self.is_terminal_thread(&target_id) {
            let pty_step = if lines >= 15 { 10 } else { 5 };
            let delta = if forward { -pty_step } else { pty_step };
            self.pending_actions.push_back(AppAction::PtyScroll {
                thread_id: target_id,
                delta,
            });
        } else {
            let action = if forward {
                TranscriptScroll::Down(lines)
            } else {
                TranscriptScroll::Up(lines)
            };
            self.scroll_target_transcript(action);
        }
    }

    pub(crate) fn has_synchronized_blocks(&self, thread_id: &str, display_md: &str) -> bool {
        match self.thread_store.thread_blocks.get(thread_id) {
            Some(blocks) if !blocks.is_empty() => {
                display_md.is_empty()
                    || self
                        .thread_store
                        .thread_blocks_synced_md
                        .get(thread_id)
                        .is_some_and(|synced| synced == display_md)
            }
            Some(_) => {
                display_md.is_empty()
                    && self
                        .thread_store
                        .thread_blocks_synced_md
                        .get(thread_id)
                        .is_some_and(String::is_empty)
            }
            None => false,
        }
    }

    pub fn toggle_transcript_cards(&mut self) {
        let target_id = self.transcript_scroll_target_id();
        if self.is_group_thread(&target_id) {
            self.interaction.status_notice =
                Some("Group folders have no collapsible cards".to_string());
            return;
        }
        let mut cards_action: Option<bool> = None;
        if let Some(blocks) = self.thread_store.thread_blocks.get_mut(&target_id) {
            let expanded = blocks.toggle_all_collapsible();
            if expanded {
                cards_action = Some(true);
            } else if blocks.blocks.iter().any(|b| {
                matches!(
                    b,
                    TranscriptBlock::ToolCall {
                        collapsed: true,
                        ..
                    } | TranscriptBlock::ShellExecution {
                        collapsed: true,
                        ..
                    }
                )
            }) {
                cards_action = Some(false);
            }
        }

        let plan_id = self.thread_store.active_thread_id.clone();
        let plan_expanded = if self
            .thread_store
            .thread_plans
            .get(&plan_id)
            .is_some_and(|entries| !entries.is_empty())
        {
            let collapsed = self
                .thread_store
                .thread_plan_collapsed
                .entry(plan_id)
                .or_insert(false);
            *collapsed = !*collapsed;
            Some(!*collapsed)
        } else {
            None
        };

        self.set_positive_toast(match (cards_action, plan_expanded) {
            (Some(true), _) => "Expanded tool/shell cards",
            (Some(false), _) => "Collapsed tool/shell cards",
            (None, Some(true)) => "Expanded plan checklist",
            (None, Some(false)) => "Collapsed plan checklist",
            (None, None) => "No collapsible tool/shell cards",
        });
    }

    pub fn active_subagent_count(&self) -> usize {
        self.thread_store
            .thread_subagents
            .get(&self.thread_store.active_thread_id)
            .map_or(0, Vec::len)
    }

    pub fn toggle_sidebar_zoom(&mut self) {
        self.ui_prefs.sidebar_unhidden_by_manage = false;
        self.clear_pane_selection();
        self.ui_prefs.sidebar_hidden = !self.ui_prefs.sidebar_hidden;
        if self.ui_prefs.sidebar_hidden && self.interaction.focused_pane == FocusedPane::Tree {
            if self.modals.is_palette_active() {
                self.modals.active = None;
            }
            self.interaction.rename_prompt = None;
            self.worktree_panel.worktree_filter_active = false;
            self.interaction.focused_pane = if self.active_is_group() {
                FocusedPane::Tree
            } else if self.active_is_terminal() {
                FocusedPane::Terminal
            } else {
                FocusedPane::Composer
            };
            if self.split.is_split() && !self.active_is_group() {
                self.split
                    .align_focus_with_active(Some(&self.thread_store.active_thread_id));
            }
            self.sync_focus_out();
        }
        self.set_positive_toast(if self.ui_prefs.sidebar_hidden {
            "Sidebar hidden (copy zoom)"
        } else {
            "Sidebar shown"
        });
        self.maybe_queue_terminal_resize();
    }

    pub(crate) fn toggle_manage_zoom_from_z(&mut self) {
        if self.ui_prefs.sidebar_unhidden_by_manage && !self.active_is_group() {
            self.ui_prefs.sidebar_unhidden_by_manage = false;
            self.toggle_composer_tree_focus();
            self.set_positive_toast("Sidebar shown");
        } else {
            self.toggle_sidebar_zoom();
        }
    }

    pub(crate) fn copy_transcript_content(&mut self, mode: CopyMode) {
        let target_id = self.transcript_scroll_target_id();
        if self.is_group_thread(&target_id) {
            self.interaction.status_notice =
                Some("Nothing to copy (group folder selected)".to_string());
            return;
        }
        if self.is_terminal_thread(&target_id) {
            let text_opt = self
                .thread_store
                .pty_screens
                .get(&target_id)
                .map(PtyScreenSnapshot::plain_text)
                .filter(|s| !s.trim().is_empty());
            let Some(text) = text_opt else {
                self.interaction.status_notice =
                    Some("Nothing to copy (terminal screen is empty)".to_string());
                return;
            };
            self.finish_copy_to_clipboard("terminal screen", text);
            return;
        }
        let display_md = if target_id == self.thread_store.active_thread_id {
            self.thread_store.active_transcript_md.as_str()
        } else {
            self.thread_store
                .thread_transcripts
                .get(&target_id)
                .map(String::as_str)
                .unwrap_or("")
        };
        let use_blocks = self.has_synchronized_blocks(&target_id, display_md);

        let extracted = match mode {
            CopyMode::LastReply => {
                if use_blocks {
                    self.thread_store
                        .thread_blocks
                        .get(&target_id)
                        .and_then(ThreadTranscript::latest_assistant_text)
                } else {
                    extract_last_assistant_md(display_md)
                }
            }
            CopyMode::CodeBlock => {
                if use_blocks {
                    self.thread_store
                        .thread_blocks
                        .get(&target_id)
                        .and_then(ThreadTranscript::latest_code_block)
                } else {
                    let mut last_code = None;
                    extract_last_fenced_code_block(display_md, &mut last_code);
                    last_code
                }
            }
            CopyMode::All => {
                if use_blocks {
                    self.thread_store
                        .thread_blocks
                        .get(&target_id)
                        .map(ThreadTranscript::full_plain_text)
                        .filter(|s| !s.trim().is_empty())
                } else {
                    let trimmed = display_md.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                }
            }
        };

        let Some(text) = extracted else {
            self.interaction.status_notice = Some(match mode {
                CopyMode::LastReply => "Nothing to copy (no assistant reply yet)".to_string(),
                CopyMode::CodeBlock => "Nothing to copy (no code block found)".to_string(),
                CopyMode::All => "Nothing to copy (transcript is empty)".to_string(),
            });
            return;
        };

        let kind = match mode {
            CopyMode::LastReply => "last reply",
            CopyMode::CodeBlock => "code block",
            CopyMode::All => "transcript",
        };
        self.finish_copy_to_clipboard(kind, text);
    }

    pub fn has_copyable_selection(&self) -> bool {
        self.interaction
            .pane_selection
            .as_ref()
            .is_some_and(PaneSelection::is_copyable)
    }

    fn extract_live_selection_fallback(
        &self,
        sel: &crate::selection::PaneSelection,
        slot_id: Option<crate::split::SlotId>,
    ) -> String {
        if sel.pane == crate::selection::SelectionPane::SideQuestion {
            let Some(ref hit) = self.interaction.side_question_modal_hit_map else {
                return String::new();
            };
            return self.extract_selection_text_with_lines(
                sel,
                "",
                &hit.rendered_lines,
                &hit.rendered_meta,
            );
        }
        if self.split.is_split() {
            if let Some(hit) = slot_id.and_then(|sid| self.split.hit_for_slot(sid)) {
                let tid = hit
                    .thread_id
                    .as_deref()
                    .or(sel.thread_id.as_deref())
                    .unwrap_or(&self.thread_store.active_thread_id);
                return self.extract_selection_text_with_lines(
                    sel,
                    tid,
                    &hit.rendered_lines,
                    &hit.rendered_meta,
                );
            }
        }
        let fallback_tid;
        let tid = match sel.thread_id.as_deref() {
            Some(id) => id,
            None => {
                fallback_tid = self.visible_right_pane_target().1;
                &fallback_tid
            }
        };
        self.extract_selection_text_with_lines(
            sel,
            tid,
            &self.interaction.last_rendered_lines,
            &self.interaction.last_rendered_meta,
        )
    }

    pub fn copy_active_selection(&mut self) -> bool {
        let Some(sel) = self
            .interaction
            .pane_selection
            .as_ref()
            .filter(|s| s.is_copyable())
            .cloned()
        else {
            return false;
        };
        let slot_id = if self.split.is_split() {
            self.split.selection_slot
        } else {
            None
        };
        let flash_pane = match sel.pane {
            crate::selection::SelectionPane::Terminal => FocusedPane::Terminal,
            crate::selection::SelectionPane::Transcript
            | crate::selection::SelectionPane::WorktreeDiff
            | crate::selection::SelectionPane::SubagentInspector
            | crate::selection::SelectionPane::TraceInspector
            | crate::selection::SelectionPane::SideQuestion => FocusedPane::Transcript,
        };
        let text = match sel.selected_text.clone() {
            Some(t) => t,
            None => self.extract_live_selection_fallback(&sel, slot_id),
        };
        let was_dragging = sel.dragging;
        self.clear_pane_selection();
        if was_dragging {
            self.interaction.suppress_drag_until_up = true;
        }
        if text.is_empty() {
            return false;
        }
        let copy_kind = if sel.pane == crate::selection::SelectionPane::SideQuestion {
            "side-question selection"
        } else {
            "selection"
        };
        self.finish_copy_to_clipboard(copy_kind, text);
        if sel.pane != crate::selection::SelectionPane::SideQuestion {
            self.trigger_copy_flash_for_slot(flash_pane, slot_id, true);
        }
        true
    }

    pub(super) fn finish_copy_to_clipboard(&mut self, kind: &str, text: String) {
        let char_count = text.chars().count();
        self.interaction.last_copied_text = Some(text.clone());
        let flash_pane = match self.interaction.pane_selection.as_ref().map(|s| s.pane) {
            Some(crate::selection::SelectionPane::Terminal) => FocusedPane::Terminal,
            Some(
                crate::selection::SelectionPane::Transcript
                | crate::selection::SelectionPane::WorktreeDiff
                | crate::selection::SelectionPane::SubagentInspector
                | crate::selection::SelectionPane::TraceInspector
                | crate::selection::SelectionPane::SideQuestion,
            ) => FocusedPane::Transcript,
            None => {
                let target_id = self.transcript_scroll_target_id();
                if self.is_terminal_thread(&target_id) {
                    FocusedPane::Terminal
                } else {
                    FocusedPane::Transcript
                }
            }
        };
        if self.top_modal() != Some(crate::app::ActiveModal::SideQuestion) {
            let border_only = self.interaction.pane_selection.is_none() || kind != "selection";
            self.trigger_copy_flash(flash_pane, border_only);
        }
        let osc52_supported = self
            .services
            .terminal
            .capabilities(&crate::terminal::TerminalEnv::from_env())
            .osc52_clipboard;
        if self.ui_prefs.async_clipboard {
            let osc52_copied = osc52_supported && self.services.clipboard.copy_osc52_only(&text);
            if osc52_copied {
                self.set_positive_toast(format!("Copied {kind} ({char_count} chars) via osc52"));
            } else {
                self.set_persistent_notice(format!("Copying {kind} ({char_count} chars)..."));
            }
            self.pending_actions.push_back(AppAction::CopyToClipboard {
                kind: kind.to_string(),
                text,
                osc52_copied,
            });
            return;
        }
        let copy_res = if osc52_supported {
            self.services.clipboard.copy(&text)
        } else {
            self.services.clipboard.copy_native_only(&text)
        };
        match copy_res {
            Ok(backend) => {
                self.set_positive_toast(format!(
                    "Copied {kind} ({char_count} chars) via {backend}"
                ));
            }
            Err(err) => {
                self.set_persistent_notice(format!(
                    "Copy failed for {kind} ({char_count} chars): {err}"
                ));
            }
        }
    }

    pub fn current_transcript_inner_width(&self) -> usize {
        if let Some(area) = self.interaction.last_frame_area {
            let target_id = self.transcript_scroll_target_id();
            if self.split.is_split() {
                let stage_slot = self.split.stage_slot_id();
                let stage_preview_active = self.is_stage_preview_active();
                let expected_count = self.split.visible_pane_count(stage_preview_active);
                if self.split.rendered_panes.len() == expected_count {
                    if let Some(pane) = self
                        .split
                        .rendered_panes
                        .iter()
                        .find(|p| p.thread_id.as_deref() == Some(target_id.as_str()))
                        .or_else(|| {
                            self.split
                                .rendered_panes
                                .iter()
                                .find(|p| p.slot_id == stage_slot)
                        })
                    {
                        let w = pane
                            .content_inner
                            .map(|r| r.width)
                            .unwrap_or_else(|| pane.outer_rect.width.saturating_sub(2));
                        if w >= 1 {
                            return w as usize;
                        }
                    }
                }
                let layout = crate::render::compute_app_layout(self, area, 0, true);
                let slots = self
                    .split
                    .compute_split_rects_with_preview(layout.transcript_area, stage_preview_active);
                let target_slot = self.split.slot_for_thread(&target_id).unwrap_or(stage_slot);
                if let Some(slot) = slots
                    .iter()
                    .find(|s| s.slot_id == target_slot)
                    .or_else(|| slots.iter().find(|s| s.slot_id == self.split.focused_pane))
                {
                    let w = slot.rect.width.saturating_sub(2);
                    if w >= 1 {
                        return w as usize;
                    }
                }
            }
            let strip_h = if self.ui_prefs.chrome_visibility.show_subagents {
                let sub_count = self
                    .thread_store
                    .thread_subagents
                    .get(&target_id)
                    .map_or(0, Vec::len);
                crate::layout::subagent_strip_height(sub_count)
            } else {
                0
            };
            let layout = crate::render::compute_app_layout(self, area, strip_h, false);
            let w = if self.ui_prefs.sidebar_hidden {
                layout.transcript_area.width
            } else {
                layout.transcript_area.width.saturating_sub(2)
            };
            if w >= 1 {
                return w as usize;
            }
        }
        80
    }

    fn search_anchor_for(&self, target_id: &str, total_lines: usize) -> Option<usize> {
        let vp = self.transcript_viewport(target_id);
        match self.interaction.transcript_search.direction {
            SearchDirection::Forward => Some(vp.scroll_offset()),
            SearchDirection::Reverse => {
                let vp_h = if self.interaction.transcript_viewport_height > 0 {
                    self.interaction.transcript_viewport_height as usize
                } else {
                    total_lines.max(1)
                };
                Some(
                    vp.scroll_offset()
                        .saturating_add(vp_h.saturating_sub(1))
                        .min(total_lines.saturating_sub(1)),
                )
            }
        }
    }

    fn scroll_transcript_to_line(&mut self, target_id: &str, line_idx: usize, total_lines: usize) {
        let vp_h = if self.interaction.transcript_viewport_height > 0 {
            self.interaction.transcript_viewport_height as usize
        } else {
            20
        };
        let max_scroll = total_lines.saturating_sub(vp_h);
        let has_vp_height = self.interaction.transcript_viewport_height > 0;
        let vp = self.transcript_viewport_mut(target_id);
        if has_vp_height || vp.max_scroll == 0 {
            vp.max_scroll = max_scroll;
        }
        let eff_max = vp.max_scroll;
        let cur = vp.scroll_offset.min(eff_max);
        let new_offset = if line_idx < cur {
            line_idx.saturating_sub(vp_h / 4).min(eff_max)
        } else if line_idx >= cur + vp_h {
            (line_idx + 1)
                .saturating_sub(vp_h)
                .saturating_add(vp_h / 4)
                .min(eff_max)
        } else {
            cur
        };
        vp.scroll_offset = new_offset;
        vp.auto_scroll = eff_max > 0 && new_offset >= eff_max;
    }

    pub(super) fn recompute_transcript_search_and_scroll(&mut self) {
        let target_id = self.transcript_scroll_target_id();
        if self.is_terminal_thread(&target_id) || self.is_group_thread(&target_id) {
            self.interaction
                .transcript_search
                .recompute_matches(&[], None);
            return;
        }
        let width = self.current_transcript_inner_width();
        let lines = crate::render::build_transcript_wrapped_lines(self, &target_id, width);
        let anchor = self.search_anchor_for(&target_id, lines.len());
        self.interaction
            .transcript_search
            .recompute_matches(&lines, anchor);
        if let Some(line_idx) = self.interaction.transcript_search.active_line_index() {
            self.scroll_transcript_to_line(&target_id, line_idx, lines.len());
        }
    }

    pub(super) fn step_transcript_search(&mut self, next: bool) {
        let target_id = self.transcript_scroll_target_id();
        if self.is_terminal_thread(&target_id) || self.is_group_thread(&target_id) {
            return;
        }
        let width = self.current_transcript_inner_width();
        let lines = crate::render::build_transcript_wrapped_lines(self, &target_id, width);
        if !self.interaction.transcript_search.query.is_empty() {
            let old_matches = std::mem::take(&mut self.interaction.transcript_search.matches);
            let old_idx = self.interaction.transcript_search.current_index;
            let prev_active = old_idx.and_then(|i| old_matches.get(i)).cloned();
            let anchor = self.search_anchor_for(&target_id, lines.len());
            self.interaction
                .transcript_search
                .recompute_matches(&lines, anchor);
            if self.interaction.transcript_search.matches == old_matches {
                self.interaction.transcript_search.current_index = old_idx;
            } else if let Some(prev_m) = prev_active {
                if let Some(pos) = self
                    .interaction
                    .transcript_search
                    .matches
                    .iter()
                    .position(|m| *m == prev_m)
                {
                    self.interaction.transcript_search.current_index = Some(pos);
                } else if let (Some(oi), false) = (
                    old_idx,
                    self.interaction.transcript_search.matches.is_empty(),
                ) {
                    self.interaction.transcript_search.current_index =
                        Some(oi.min(self.interaction.transcript_search.matches.len() - 1));
                }
            }
        }
        let moved = if next {
            self.interaction.transcript_search.next_match().is_some()
        } else {
            self.interaction.transcript_search.prev_match().is_some()
        };
        if moved {
            if let Some(line_idx) = self.interaction.transcript_search.active_line_index() {
                self.scroll_transcript_to_line(&target_id, line_idx, lines.len());
            }
        }
    }

    pub(super) fn open_transcript_search(&mut self, direction: SearchDirection) {
        self.interaction.transcript_search.open(direction);
        self.interaction.pending_g_prefix = false;
    }

    pub(super) fn scroll_target_transcript(&mut self, action: TranscriptScroll) {
        let target_id = self.transcript_scroll_target_id();
        let vp = self.transcript_viewport_mut(&target_id);
        match action {
            TranscriptScroll::Up(lines) => vp.scroll_up(lines),
            TranscriptScroll::Down(lines) => vp.scroll_down(lines),
            TranscriptScroll::Top => vp.scroll_to_top(),
            TranscriptScroll::Bottom => vp.scroll_to_bottom(),
        }
        self.sync_focus_out();
    }
}
