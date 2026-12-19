use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::engine_port::{ExecutionSpan, SpanKind};
use crate::split::SlotId;
use crate::status::now_epoch_ms;
use crate::ui::tree::TreeNode;

use super::trace_rows::{format_row_copy_text, newest_trace_id};
pub use super::trace_rows::{build_trace_display_rows, TraceDisplayRow, TraceTurnSummary};
use super::types::{App, AppAction, FocusedPane};
use super::workspace_label::effective_thread_workspace_path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceInspectorState {
    pub thread_id: String,
    pub spans: Vec<ExecutionSpan>,
    pub expanded_turns: HashSet<String>,
    pub expanded_subagents: HashSet<String>,
    pub selected_row: usize,
    pub drilldown_open: bool,
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub auto_follow: bool,
    pub loading: bool,
    pub last_dispatched_thread: Option<String>,
    pub user_toggled_turns: bool,
    pub ensure_selected_visible: bool,
}

impl TraceInspectorState {
    pub fn new(thread_id: impl Into<String>) -> Self {
        let thread_id = thread_id.into();
        Self {
            last_dispatched_thread: Some(thread_id.clone()),
            thread_id,
            spans: Vec::new(),
            expanded_turns: HashSet::new(),
            expanded_subagents: HashSet::new(),
            selected_row: 0,
            drilldown_open: false,
            scroll_y: 0,
            max_scroll: 0,
            auto_follow: true,
            loading: true,
            user_toggled_turns: false,
            ensure_selected_visible: true,
        }
    }

    pub fn display_rows(&self) -> Vec<TraceDisplayRow> {
        build_trace_display_rows(&self.spans, &self.expanded_turns, &self.expanded_subagents)
    }

    pub fn apply_layout(&mut self, max_scroll: usize, rendered_scroll_y: usize) {
        self.max_scroll = max_scroll;
        self.scroll_y = rendered_scroll_y.min(max_scroll);
        self.ensure_selected_visible = false;
    }

    pub fn scroll_up(&mut self, lines: usize) {
        if lines == 0 {
            return;
        }
        self.scroll_y = self.scroll_y.saturating_sub(lines);
        self.auto_follow = false;
        self.ensure_selected_visible = false;
    }

    pub fn scroll_down(&mut self, lines: usize) {
        if lines == 0 {
            return;
        }
        self.scroll_y = self.scroll_y.saturating_add(lines).min(self.max_scroll);
        self.auto_follow = false;
        self.ensure_selected_visible = false;
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll_y = 0;
        self.selected_row = 0;
        self.auto_follow = false;
        self.ensure_selected_visible = true;
    }

    pub fn scroll_to_bottom(&mut self) {
        let row_count = self.display_rows().len();
        self.selected_row = row_count.saturating_sub(1);
        self.scroll_y = self.max_scroll;
        self.auto_follow = true;
        self.ensure_selected_visible = true;
    }

    fn clamp_selected_row(&mut self, row_count: usize) {
        if row_count == 0 {
            self.selected_row = 0;
        } else if self.selected_row >= row_count {
            self.selected_row = row_count - 1;
        }
    }

    fn auto_expand_newest_turn(&mut self, force_latest: bool) {
        if let Some(latest) = newest_trace_id(&self.spans) {
            if !self.user_toggled_turns {
                self.expanded_turns.clear();
                self.expanded_turns.insert(latest);
            } else if force_latest && (self.auto_follow || self.expanded_turns.is_empty()) {
                self.expanded_turns.insert(latest);
            }
        }
    }
}

impl App {
    pub fn is_trace_inspector_visible(&self) -> bool {
        self.interaction.trace_inspector.is_some() && !self.is_worktree_diff_preview()
    }

    pub fn is_focused_trace_inspector_active(&self) -> bool {
        self.is_trace_inspector_visible()
            && (!self.split.is_split() || self.split.is_stage_focused())
    }

    pub fn reset_trace_inspector_state(&mut self) {
        self.interaction.trace_inspector = None;
    }

    pub fn open_trace_inspector(&mut self, thread_id: &str) {
        if thread_id.is_empty() {
            return;
        }
        if self.is_terminal_thread(thread_id) || self.is_group_thread(thread_id) {
            self.set_persistent_notice("Execution trace is only available for agent threads");
            return;
        }

        self.clear_inspected_subagent();
        self.reset_stage_overlays();
        self.clear_pane_selection();
        let already_same = self
            .interaction
            .trace_inspector
            .as_ref()
            .is_some_and(|t| t.thread_id == thread_id);
        if !already_same {
            self.interaction.trace_inspector = Some(TraceInspectorState::new(thread_id));
        } else if let Some(ref mut trace) = self.interaction.trace_inspector {
            trace.loading = true;
            trace.last_dispatched_thread = Some(thread_id.to_string());
            trace.ensure_selected_visible = true;
        }

        self.pending_actions
            .push_back(AppAction::FetchExecutionTrace {
                thread_id: thread_id.to_string(),
            });
        self.pending_actions
            .push_back(AppAction::ListSnapshots {
                thread_id: thread_id.to_string(),
            });

        if self.split.is_split() {
            let stage_slot = self.split.stage_slot_id();
            let _ = self.split.focus_slot(stage_slot);
            self.interaction.focused_pane = FocusedPane::Transcript;
        } else {
            if self.thread_store.active_thread_id != thread_id
                && self.thread_store.threads.iter().any(|t| t.id == thread_id)
            {
                let mut saved = self.interaction.trace_inspector.take();
                self.switch_thread(thread_id.to_string());
                self.interaction.trace_inspector = saved.take();
            }
            self.interaction.focused_pane = FocusedPane::Transcript;
        }
        self.sync_focus_out();
    }

    pub fn toggle_trace_inspector(&mut self) {
        if self.is_trace_inspector_visible() {
            self.exit_trace_inspector();
            self.sync_focus_out();
            return;
        }
        let target = self.resolve_trace_target_thread_id();
        self.open_trace_inspector(&target);
    }

    fn resolve_trace_target_thread_id(&self) -> String {
        if self.interaction.focused_pane == FocusedPane::Tree {
            if let Some(node) = self
                .thread_store
                .tree
                .selected_index()
                .and_then(|idx| self.thread_store.tree.nodes.get(idx))
            {
                match node {
                    TreeNode::Thread(t) => return t.id.clone(),
                    TreeNode::Subagent {
                        parent_thread_id, ..
                    } => return parent_thread_id.clone(),
                    _ => {}
                }
            }
        }
        self.thread_store.active_thread_id.clone()
    }

    fn restore_focus_for_active_thread(&mut self) -> FocusedPane {
        if self.active_is_group() {
            self.ui_prefs.sidebar_hidden = false;
            FocusedPane::Tree
        } else if self.active_is_terminal() {
            FocusedPane::Terminal
        } else {
            FocusedPane::Composer
        }
    }

    pub fn exit_trace_inspector(&mut self) {
        let Some(prev) = self.interaction.trace_inspector.take() else {
            return;
        };
        self.clear_pane_selection();

        if self.split.is_split() {
            let stage_slot = self.split.stage_slot_id();
            if self.split.is_stage_focused() {
                let target_slot = self
                    .split
                    .pinned_slot_for_thread(&prev.thread_id)
                    .or_else(|| {
                        self.split
                            .active_stage
                            .as_deref()
                            .filter(|&sid| sid == prev.thread_id && !self.is_group_thread(sid))
                            .map(|_| stage_slot)
                    })
                    .or_else(|| {
                        self.split
                            .last_focused_pane
                            .filter(|&s| s != stage_slot && s.index() < self.split.pane_count())
                    })
                    .or_else(|| {
                        (0..self.split.pane_count())
                            .filter_map(SlotId::from_index)
                            .find(|&s| s != stage_slot)
                    });
                if let Some(slot) = target_slot {
                    let _ = self.split.focus_slot(slot);
                    if let Some(tid) = self.split.thread_at_slot(slot.index()).map(str::to_string) {
                        if tid != self.thread_store.active_thread_id
                            && self.thread_store.threads.iter().any(|t| t.id == tid)
                        {
                            self.switch_thread(tid);
                        }
                    }
                }
            }
            if self.interaction.focused_pane == FocusedPane::Transcript {
                self.interaction.focused_pane = self.restore_focus_for_active_thread();
            }
        } else if matches!(
            self.interaction.focused_pane,
            FocusedPane::Transcript | FocusedPane::Composer | FocusedPane::Terminal
        ) {
            self.interaction.focused_pane = self.restore_focus_for_active_thread();
        }
    }

    pub fn scroll_trace_inspector_up(&mut self, lines: usize) {
        if let Some(ref mut trace) = self.interaction.trace_inspector {
            trace.scroll_up(lines);
        }
    }

    pub fn scroll_trace_inspector_down(&mut self, lines: usize) {
        if let Some(ref mut trace) = self.interaction.trace_inspector {
            trace.scroll_down(lines);
        }
    }

    pub fn apply_execution_spans_loaded(&mut self, thread_id: &str, mut spans: Vec<ExecutionSpan>) {
        let Some(ref mut trace) = self.interaction.trace_inspector else {
            return;
        };
        if trace.thread_id != thread_id {
            return;
        }
        spans.sort_by(|a, b| {
            a.started_at_ms
                .cmp(&b.started_at_ms)
                .then_with(|| a.span_id.cmp(&b.span_id))
        });
        trace.spans = spans;
        trace.loading = false;
        trace.auto_expand_newest_turn(false);
        trace.ensure_selected_visible = true;
        let row_count = trace.display_rows().len();
        trace.clamp_selected_row(row_count);
    }

    pub fn apply_execution_span_updated(&mut self, thread_id: &str, span: ExecutionSpan) {
        let Some(ref mut trace) = self.interaction.trace_inspector else {
            return;
        };
        if trace.thread_id != thread_id {
            return;
        }
        let anchor_identity = if trace.drilldown_open || !trace.auto_follow || trace.selected_row > 0
        {
            trace.display_rows().get(trace.selected_row).map(|row| match row {
                TraceDisplayRow::TurnHeader(t) => (t.trace_id.clone(), None),
                TraceDisplayRow::SpanRow { span, .. } => {
                    (span.trace_id.clone(), Some(span.span_id.clone()))
                }
            })
        } else {
            None
        };
        let is_new_trace = !trace.spans.iter().any(|s| s.trace_id == span.trace_id);
        if let Some(existing) = trace.spans.iter_mut().find(|s| s.span_id == span.span_id) {
            *existing = span;
        } else {
            trace.spans.push(span);
        }
        trace.spans.sort_by(|a, b| {
            a.started_at_ms
                .cmp(&b.started_at_ms)
                .then_with(|| a.span_id.cmp(&b.span_id))
        });
        trace.loading = false;
        if anchor_identity.is_none() {
            trace.auto_expand_newest_turn(is_new_trace);
        } else if trace.auto_follow && !trace.drilldown_open {
            if let Some(latest) = newest_trace_id(&trace.spans) {
                if !trace.user_toggled_turns {
                    trace.expanded_turns.insert(latest);
                }
            }
        }
        let rows = trace.display_rows();
        if let Some((ref target_trace_id, ref target_span_id)) = anchor_identity {
            if let Some(new_idx) = rows
                .iter()
                .position(|row| match (row, target_span_id) {
                    (TraceDisplayRow::SpanRow { span, .. }, Some(sid)) => {
                        span.trace_id == *target_trace_id && span.span_id == *sid
                    }
                    (TraceDisplayRow::TurnHeader(t), None) => t.trace_id == *target_trace_id,
                    _ => false,
                })
                .or_else(|| {
                    rows.iter().position(|row| {
                        matches!(row, TraceDisplayRow::TurnHeader(t) if t.trace_id == *target_trace_id)
                    })
                })
            {
                trace.selected_row = new_idx;
                if trace.drilldown_open {
                    trace.ensure_selected_visible = true;
                }
            } else {
                trace.clamp_selected_row(rows.len());
            }
        } else {
            trace.clamp_selected_row(rows.len());
        }
    }

    pub(super) fn handle_key_trace_inspector(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        if key.code == KeyCode::Char('t') && no_ctrl_alt && !shift {
            self.exit_trace_inspector();
            self.sync_focus_out();
            return true;
        }

        if (key.code == KeyCode::Esc && no_ctrl_alt)
            || (key.code == KeyCode::Char('q') && no_ctrl_alt && !shift)
        {
            if self.interaction.pane_selection.is_some() {
                self.clear_pane_selection();
            } else if self
                .interaction
                .trace_inspector
                .as_ref()
                .is_some_and(|t| t.drilldown_open)
            {
                if let Some(ref mut trace) = self.interaction.trace_inspector {
                    trace.drilldown_open = false;
                    trace.ensure_selected_visible = true;
                }
            } else {
                self.exit_trace_inspector();
            }
            self.sync_focus_out();
            return true;
        }

        match (key.code, ctrl, alt, shift) {
            (KeyCode::PageUp, false, false, false)
            | (KeyCode::Char('u' | 'U'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_trace_inspector_up(step);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::PageDown, false, false, false)
            | (KeyCode::Char('d' | 'D'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_trace_inspector_down(step);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('b' | 'B'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_trace_inspector_up(step);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('f' | 'F'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_trace_inspector_down(step);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Up | KeyCode::Char('k'), false, false, false) => {
                if let Some(ref mut trace) = self.interaction.trace_inspector {
                    let row_count = trace.display_rows().len();
                    trace.clamp_selected_row(row_count);
                    trace.selected_row = trace.selected_row.saturating_sub(1);
                    trace.auto_follow = false;
                    trace.ensure_selected_visible = true;
                }
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Down | KeyCode::Char('j'), false, false, false) => {
                if let Some(ref mut trace) = self.interaction.trace_inspector {
                    let row_count = trace.display_rows().len();
                    if row_count > 0 {
                        trace.selected_row = (trace.selected_row + 1).min(row_count - 1);
                    }
                    trace.auto_follow = false;
                    trace.ensure_selected_visible = true;
                }
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Home, false, false, false) => {
                if let Some(ref mut trace) = self.interaction.trace_inspector {
                    trace.scroll_to_top();
                }
                self.sync_focus_out();
                return true;
            }
            (KeyCode::End, false, false, false) | (KeyCode::Char('G'), false, false, _) => {
                if let Some(ref mut trace) = self.interaction.trace_inspector {
                    trace.scroll_to_bottom();
                }
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Enter, false, false, false) => {
                if let Some(ref mut trace) = self.interaction.trace_inspector {
                    let rows = trace.display_rows();
                    if !rows.is_empty() {
                        trace.drilldown_open = !trace.drilldown_open;
                        trace.ensure_selected_visible = true;
                    }
                }
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Right | KeyCode::Char('l'), false, false, false) => {
                self.trace_expand_selected();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Left | KeyCode::Char('h'), false, false, false) => {
                self.trace_collapse_or_close_drilldown();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('y' | 'c'), false, false, false) => {
                self.trace_copy_selected();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('g'), false, false, false) => {
                self.trace_jump_from_selected();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('e'), false, false, false) => {
                self.export_trace_default();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('f'), false, false, false) => {
                self.trace_rewind_and_fork_selected();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('s'), false, false, false) => {
                self.trace_open_snapshots_timeline();
                return true;
            }
            _ => {}
        }

        self.set_persistent_notice("Trace inspector is read-only — press Esc to return");
        self.sync_focus_out();
        true
    }

    fn trace_expand_selected(&mut self) {
        let Some(ref mut trace) = self.interaction.trace_inspector else {
            return;
        };
        let rows = trace.display_rows();
        trace.clamp_selected_row(rows.len());
        match rows.get(trace.selected_row) {
            Some(TraceDisplayRow::TurnHeader(t)) => {
                trace.user_toggled_turns = true;
                trace.expanded_turns.insert(t.trace_id.clone());
                trace.ensure_selected_visible = true;
            }
            Some(TraceDisplayRow::SpanRow { span, .. }) if span.kind == SpanKind::Subagent => {
                trace.expanded_subagents.insert(span.span_id.clone());
                trace.ensure_selected_visible = true;
            }
            Some(TraceDisplayRow::SpanRow { .. }) => {
                trace.drilldown_open = true;
                trace.ensure_selected_visible = true;
            }
            None => {}
        }
    }

    fn trace_collapse_or_close_drilldown(&mut self) {
        let Some(ref mut trace) = self.interaction.trace_inspector else {
            return;
        };
        if trace.drilldown_open {
            trace.drilldown_open = false;
            trace.ensure_selected_visible = true;
            return;
        }
        let rows = trace.display_rows();
        trace.clamp_selected_row(rows.len());
        match rows.get(trace.selected_row) {
            Some(TraceDisplayRow::TurnHeader(t)) => {
                trace.user_toggled_turns = true;
                trace.expanded_turns.remove(&t.trace_id);
                trace.ensure_selected_visible = true;
            }
            Some(TraceDisplayRow::SpanRow {
                span,
                depth,
                is_expanded,
                ..
            }) => {
                trace.ensure_selected_visible = true;
                if span.kind == SpanKind::Subagent && *is_expanded {
                    trace.expanded_subagents.remove(&span.span_id);
                } else if *depth > 0 {
                    if let Some(pid) = span.parent_span_id.as_deref() {
                        if let Some(parent_idx) = rows.iter().position(|r| {
                            matches!(r, TraceDisplayRow::SpanRow { span: ps, .. } if ps.span_id == pid)
                        }) {
                            trace.selected_row = parent_idx;
                        }
                    }
                } else {
                    trace.user_toggled_turns = true;
                    trace.expanded_turns.remove(&span.trace_id);
                    if let Some(hdr_idx) = rows.iter().position(|r| {
                        matches!(r, TraceDisplayRow::TurnHeader(t) if t.trace_id == span.trace_id)
                    }) {
                        trace.selected_row = hdr_idx;
                    }
                }
            }
            None => {}
        }
    }

    fn selected_trace_snapshot_match(&self) -> Option<(String, Option<grein_core::SnapshotId>)> {
        let trace = self.interaction.trace_inspector.as_ref()?;
        let rows = trace.display_rows();
        let row = rows.get(trace.selected_row)?;
        let (trace_id, tool_call_id) = match row {
            TraceDisplayRow::TurnHeader(t) => (t.trace_id.as_str(), None),
            TraceDisplayRow::SpanRow { span, .. } => {
                (span.trace_id.as_str(), span.span_id.strip_prefix("tool:"))
            }
        };
        let snap_id = self
            .find_snapshot_for_trace_row(&trace.thread_id, trace_id, tool_call_id)
            .map(|s| s.id);
        Some((trace.thread_id.clone(), snap_id))
    }

    fn trace_rewind_and_fork_selected(&mut self) {
        let snap_id = self.selected_trace_snapshot_match().and_then(|(_, id)| id);
        if let Some(snapshot_id) = snap_id {
            self.pending_actions
                .push_back(AppAction::RewindAndForkSnapshot {
                    snapshot_id,
                    title: None,
                });
            self.set_typed_notice(
                super::render_cache::StatusNoticeKind::Info,
                "Rewinding & forking from snapshot...",
                None,
            );
        } else {
            self.set_typed_notice(
                super::render_cache::StatusNoticeKind::Info,
                "No snapshot recorded for this step — press s to inspect timeline",
                None,
            );
        }
    }

    fn trace_open_snapshots_timeline(&mut self) {
        let Some(trace) = self.interaction.trace_inspector.as_ref() else {
            return;
        };
        let thread_id = trace.thread_id.clone();
        let matched = self.selected_trace_snapshot_match().and_then(|(_, id)| id);
        self.open_snapshots_timeline(Some(&thread_id), matched);
    }

    fn trace_copy_selected(&mut self) {
        let copied = self.interaction.trace_inspector.as_ref().and_then(|trace| {
            let rows = trace.display_rows();
            rows.get(trace.selected_row).map(format_row_copy_text)
        });
        if let Some(text) = copied {
            self.finish_copy_to_clipboard("trace span", text);
        } else {
            self.set_persistent_notice("No trace row selected to copy");
        }
    }

    fn trace_jump_from_selected(&mut self) {
        let subagent_target = self.interaction.trace_inspector.as_ref().and_then(|trace| {
            let rows = trace.display_rows();
            match rows.get(trace.selected_row) {
                Some(TraceDisplayRow::SpanRow { span, .. }) if span.kind == SpanKind::Subagent => {
                    let sub_id = span
                        .span_id
                        .strip_prefix("subagent:")
                        .unwrap_or(&span.span_id)
                        .to_string();
                    Some((trace.thread_id.clone(), sub_id))
                }
                Some(TraceDisplayRow::SpanRow { span, .. }) => span
                    .parent_span_id
                    .as_deref()
                    .and_then(|parent| parent.strip_prefix("subagent:"))
                    .map(|sub_id| (trace.thread_id.clone(), sub_id.to_string())),
                _ => None,
            }
        });
        if let Some((thread_id, subagent_id)) = subagent_target {
            self.exit_trace_inspector();
            self.inspect_subagent(thread_id, subagent_id);
            if self.split.is_split() {
                let stage_slot = self.split.stage_slot_id();
                let _ = self.split.focus_slot(stage_slot);
                self.interaction.focused_pane = FocusedPane::Transcript;
            }
        } else {
            self.exit_trace_inspector();
        }
    }

    pub fn export_trace_default(&mut self) {
        let Some(ref trace) = self.interaction.trace_inspector else {
            self.set_persistent_notice("Open /trace before exporting execution spans");
            return;
        };
        let short_tid: String = trace
            .thread_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(12)
            .collect();
        let slug = if short_tid.is_empty() {
            "thread".to_string()
        } else {
            short_tid
        };
        let filename = format!("grein-trace-{slug}-{}.ndjson", now_epoch_ms());
        let base_dir = self.trace_workspace_base_dir(&trace.thread_id);
        self.queue_trace_export(base_dir.join(filename));
    }

    pub fn execute_trace_command(&mut self, rest: &str, _from_palette: bool) {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            self.toggle_trace_inspector();
            return;
        }
        if trimmed.eq_ignore_ascii_case("close") {
            self.exit_trace_inspector();
            self.sync_focus_out();
            return;
        }
        if trimmed.eq_ignore_ascii_case("export") {
            self.export_trace_default();
            return;
        }
        if let Some(arg) = trimmed
            .get(..6)
            .filter(|prefix| prefix.eq_ignore_ascii_case("export"))
            .and_then(|_| trimmed.get(6..))
            .filter(|s| s.starts_with(char::is_whitespace))
            .map(str::trim)
        {
            let thread_id = self
                .interaction
                .trace_inspector
                .as_ref()
                .map(|t| t.thread_id.clone())
                .unwrap_or_else(|| self.thread_store.active_thread_id.clone());
            match self.resolve_trace_export_path(arg, &thread_id) {
                Ok(path) => self.queue_trace_export(path),
                Err(msg) => self.set_persistent_notice(msg),
            }
            return;
        }
        self.set_persistent_notice("Usage: /trace [export [path] | close]");
    }

    fn trace_workspace_base_dir(&self, thread_id: &str) -> PathBuf {
        effective_thread_workspace_path(self.thread_store.thread_meta.get(thread_id))
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub(crate) fn resolve_trace_export_path(
        &self,
        raw: &str,
        thread_id: &str,
    ) -> Result<PathBuf, String> {
        let home = std::env::var("HOME").ok();
        self.resolve_trace_export_path_with_home(raw, thread_id, home.as_deref())
    }

    pub(crate) fn resolve_trace_export_path_with_home(
        &self,
        raw: &str,
        thread_id: &str,
        home: Option<&str>,
    ) -> Result<PathBuf, String> {
        let mut cleaned = raw.trim();
        if cleaned.len() >= 2
            && ((cleaned.starts_with('"') && cleaned.ends_with('"'))
                || (cleaned.starts_with('\'') && cleaned.ends_with('\'')))
        {
            cleaned = &cleaned[1..cleaned.len() - 1];
        }
        if cleaned.is_empty() {
            return Err("Export path cannot be empty".to_string());
        }
        if cleaned.contains('\0') {
            return Err("Export path contains invalid NUL byte".to_string());
        }
        if cleaned == "~" {
            return Err("Export path must include a filename, not '~'".to_string());
        }
        if matches!(cleaned, "." | "..")
            || cleaned.ends_with("/.")
            || cleaned.ends_with("/..")
            || cleaned.ends_with("\\.")
            || cleaned.ends_with("\\..")
        {
            return Err("Export path must name a target file".to_string());
        }
        if cleaned.ends_with('/') || cleaned.ends_with('\\') {
            return Err("Export path must include a filename, not a directory".to_string());
        }
        let expanded = if let Some(rest) = cleaned.strip_prefix("~/") {
            let home_dir = home
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .ok_or_else(|| "Cannot expand '~/': HOME is not set".to_string())?;
            PathBuf::from(home_dir).join(rest)
        } else {
            PathBuf::from(cleaned)
        };
        let resolved = if expanded.is_absolute() {
            expanded
        } else {
            self.trace_workspace_base_dir(thread_id).join(expanded)
        };
        if resolved.file_name().is_none()
            || matches!(
                resolved.components().next_back(),
                Some(Component::CurDir | Component::ParentDir | Component::RootDir)
            )
        {
            return Err("Export path must name a target file".to_string());
        }
        if Path::new(&resolved).is_dir() {
            return Err(format!(
                "Export path points to a directory: {}",
                resolved.display()
            ));
        }
        Ok(resolved)
    }

    fn queue_trace_export(&mut self, path: PathBuf) {
        let Some(ref trace) = self.interaction.trace_inspector else {
            self.set_persistent_notice("Open /trace before exporting execution spans");
            return;
        };
        if trace.loading {
            self.set_persistent_notice("Execution trace is still loading...");
            return;
        }
        if trace.spans.is_empty() {
            self.set_persistent_notice("No execution spans to export");
            return;
        }
        let spans = trace.spans.clone();
        self.pending_actions
            .push_back(AppAction::ExportExecutionTrace { path, spans });
    }
}
