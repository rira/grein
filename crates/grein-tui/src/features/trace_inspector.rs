use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::{SnapshotId, WorkspaceSnapshot};
use ratatui::layout::Rect;
use ratatui::widgets::Borders;
use ratatui::Frame;

use crate::app::snapshots::{find_snapshot_for_span_in, find_snapshot_for_turn_in};
pub use crate::app::trace_rows::{build_trace_display_rows, TraceDisplayRow, TraceTurnSummary};
use crate::app::trace_rows::{format_row_copy_text, newest_trace_id};
use crate::app::AppAction;
use crate::engine_port::{ExecutionSpan, SpanKind};
use crate::render::trace_pane::{render_trace_pane, TracePaneRenderInput};
use crate::status::now_epoch_ms;

use super::spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, NoticeKind, StageFeatureComponent,
};

pub static TRACE_INSPECTOR_DESCRIPTOR: FeatureDescriptor = FeatureDescriptor {
    id: FeatureId::TraceInspector,
    slug: "trace",
    name: "Trace Inspector",
    description: "Execution trace waterfall inspector stage view",
    kind: FeatureKind::StageView,
    commands: &[FeatureCommandSpec {
        name: "trace",
        aliases: &["waterfall"],
        description: "Toggle execution trace waterfall inspector or export NDJSON",
    }],
    keybinds: &[
        FeatureKeybindSpec {
            action_id: "move_up",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["k", "up"],
            description: "Select previous trace row",
        },
        FeatureKeybindSpec {
            action_id: "move_down",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["j", "down"],
            description: "Select next trace row",
        },
        FeatureKeybindSpec {
            action_id: "jump_top",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["home"],
            description: "Jump to newest trace row",
        },
        FeatureKeybindSpec {
            action_id: "jump_bottom",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["end", "G"],
            description: "Jump to oldest trace row",
        },
        FeatureKeybindSpec {
            action_id: "scroll_half_up",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["pageup", "ctrl+u"],
            description: "Scroll trace waterfall half-page up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_half_down",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["pagedown", "ctrl+d"],
            description: "Scroll trace waterfall half-page down",
        },
        FeatureKeybindSpec {
            action_id: "scroll_page_up",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["ctrl+b"],
            description: "Scroll trace waterfall full page up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_page_down",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["ctrl+f"],
            description: "Scroll trace waterfall full page down",
        },
        FeatureKeybindSpec {
            action_id: "toggle_drilldown",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["enter"],
            description: "Toggle detail drilldown card for selected row",
        },
        FeatureKeybindSpec {
            action_id: "expand",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["right", "l"],
            description: "Expand selected turn or subagent, or open drilldown",
        },
        FeatureKeybindSpec {
            action_id: "collapse",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["left", "h"],
            description: "Close drilldown or collapse selected turn/subagent",
        },
        FeatureKeybindSpec {
            action_id: "copy_row",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["y", "c"],
            description: "Copy selected trace span details",
        },
        FeatureKeybindSpec {
            action_id: "jump_subagent",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["g"],
            description: "Jump to inspected subagent or close trace",
        },
        FeatureKeybindSpec {
            action_id: "export",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["e"],
            description: "Export execution trace spans to NDJSON",
        },
        FeatureKeybindSpec {
            action_id: "rewind_and_fork",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["f"],
            description: "Rewind and fork from snapshot for selected step",
        },
        FeatureKeybindSpec {
            action_id: "open_snapshots",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["s"],
            description: "Open snapshots timeline at matching snapshot",
        },
        FeatureKeybindSpec {
            action_id: "close",
            scope: KeyScope::FeatureView(FeatureId::TraceInspector),
            default_chords: &["t", "q", "esc"],
            description: "Close trace inspector",
        },
    ],
};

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

    pub fn clamp_selected_row(&mut self, row_count: usize) {
        if row_count == 0 {
            self.selected_row = 0;
        } else if self.selected_row >= row_count {
            self.selected_row = row_count - 1;
        }
    }

    pub(crate) fn auto_expand_newest_turn(&mut self, force_latest: bool) {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceActionTarget {
    JumpToSubagent {
        thread_id: String,
        subagent_id: String,
    },
    OpenSnapshotsTimeline {
        thread_id: String,
        preselect: Option<SnapshotId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraceKeyResult {
    pub outcome: FeatureEventOutcome,
    pub target: Option<TraceActionTarget>,
}

pub fn open_or_refresh_trace_state(slot: &mut Option<TraceInspectorState>, thread_id: &str) {
    let already_same = slot.as_ref().is_some_and(|t| t.thread_id == thread_id);
    if !already_same {
        *slot = Some(TraceInspectorState::new(thread_id));
    } else if let Some(ref mut trace) = slot {
        trace.loading = true;
        trace.last_dispatched_thread = Some(thread_id.to_string());
        trace.ensure_selected_visible = true;
    }
}

pub fn apply_spans_loaded(
    trace: &mut TraceInspectorState,
    thread_id: &str,
    mut spans: Vec<ExecutionSpan>,
) {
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

pub fn apply_span_updated(trace: &mut TraceInspectorState, thread_id: &str, span: ExecutionSpan) {
    if trace.thread_id != thread_id {
        return;
    }
    let anchor_identity = if trace.drilldown_open || !trace.auto_follow || trace.selected_row > 0 {
        trace
            .display_rows()
            .get(trace.selected_row)
            .map(|row| match row {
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

pub fn expand_selected_row(trace: &mut TraceInspectorState) {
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

pub fn collapse_or_close_drilldown(trace: &mut TraceInspectorState) {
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
                if let Some(hdr_idx) = rows.iter().position(
                    |r| matches!(r, TraceDisplayRow::TurnHeader(t) if t.trace_id == span.trace_id),
                ) {
                    trace.selected_row = hdr_idx;
                }
            }
        }
        None => {}
    }
}

pub fn selected_snapshot_id(
    trace: &TraceInspectorState,
    snapshots: &[WorkspaceSnapshot],
) -> Option<SnapshotId> {
    let rows = trace.display_rows();
    let row = rows.get(trace.selected_row)?;
    match row {
        TraceDisplayRow::TurnHeader(t) => find_snapshot_for_turn_in(snapshots, &t.trace_id),
        TraceDisplayRow::SpanRow { span, .. } => find_snapshot_for_span_in(snapshots, span),
    }
    .map(|s| s.id)
}

pub fn selected_subagent_target(trace: &TraceInspectorState) -> Option<(String, String)> {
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
}

pub fn copy_selected_effects(trace: &TraceInspectorState) -> Vec<HostEffect> {
    let rows = trace.display_rows();
    if let Some(row) = rows.get(trace.selected_row) {
        vec![HostEffect::CopyText {
            label: "trace span",
            text: format_row_copy_text(row),
        }]
    } else {
        vec![HostEffect::ShowNotice {
            kind: NoticeKind::Warning,
            message: "No trace row selected to copy".to_string(),
            detail: None,
        }]
    }
}

pub fn rewind_and_fork_selected_effects(
    trace: &TraceInspectorState,
    snapshots: &[WorkspaceSnapshot],
) -> Vec<HostEffect> {
    if let Some(snapshot_id) = selected_snapshot_id(trace, snapshots) {
        vec![
            HostEffect::QueueAction(AppAction::RewindAndForkSnapshot {
                snapshot_id,
                title: None,
            }),
            HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: "Rewinding & forking from snapshot...".to_string(),
                detail: None,
            },
        ]
    } else {
        vec![HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message: "No snapshot recorded for this step — press s to inspect timeline".to_string(),
            detail: None,
        }]
    }
}

pub fn default_export_path(
    thread_id: &str,
    workspace_base_dir: Option<&Path>,
    now_ms: u64,
) -> PathBuf {
    let short_tid: String = thread_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(12)
        .collect();
    let slug = if short_tid.is_empty() {
        "thread".to_string()
    } else {
        short_tid
    };
    let filename = format!("grein-trace-{slug}-{now_ms}.ndjson");
    let base_dir = workspace_base_dir
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    base_dir.join(filename)
}

pub fn build_export_effects(trace: &TraceInspectorState, path: PathBuf) -> Vec<HostEffect> {
    if trace.loading {
        return vec![HostEffect::ShowNotice {
            kind: NoticeKind::Warning,
            message: "Execution trace is still loading...".to_string(),
            detail: None,
        }];
    }
    if trace.spans.is_empty() {
        return vec![HostEffect::ShowNotice {
            kind: NoticeKind::Warning,
            message: "No execution spans to export".to_string(),
            detail: None,
        }];
    }
    vec![HostEffect::QueueAction(AppAction::ExportExecutionTrace {
        path,
        spans: trace.spans.clone(),
    })]
}

pub fn export_default_effects(
    trace: &TraceInspectorState,
    workspace_base_dir: Option<&Path>,
    now_ms: u64,
) -> Vec<HostEffect> {
    let path = default_export_path(&trace.thread_id, workspace_base_dir, now_ms);
    build_export_effects(trace, path)
}

pub fn handle_trace_key_with_target(
    trace: &mut TraceInspectorState,
    snapshots: &[WorkspaceSnapshot],
    workspace_base_dir: Option<&Path>,
    key: KeyEvent,
    host: &HostView<'_>,
) -> TraceKeyResult {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let no_ctrl_alt = !ctrl && !alt;

    if key.code == KeyCode::Char('t') && no_ctrl_alt && !shift {
        return TraceKeyResult {
            outcome: FeatureEventOutcome::handled(vec![
                HostEffect::CloseSelf,
                HostEffect::SyncFocusOut,
            ]),
            target: None,
        };
    }

    if (key.code == KeyCode::Esc && no_ctrl_alt)
        || (key.code == KeyCode::Char('q') && no_ctrl_alt && !shift)
    {
        let mut effects = Vec::new();
        if host.has_pane_selection {
            effects.push(HostEffect::ClearPaneSelection);
        } else if trace.drilldown_open {
            trace.drilldown_open = false;
            trace.ensure_selected_visible = true;
        } else {
            effects.push(HostEffect::CloseSelf);
        }
        effects.push(HostEffect::SyncFocusOut);
        return TraceKeyResult {
            outcome: FeatureEventOutcome::handled(effects),
            target: None,
        };
    }

    let mut effects = Vec::new();
    match (key.code, ctrl, alt, shift) {
        (KeyCode::PageUp, false, false, false) | (KeyCode::Char('u' | 'U'), true, false, _) => {
            trace.scroll_up(host.half_page_lines);
        }
        (KeyCode::PageDown, false, false, false) | (KeyCode::Char('d' | 'D'), true, false, _) => {
            trace.scroll_down(host.half_page_lines);
        }
        (KeyCode::Char('b' | 'B'), true, false, _) => {
            trace.scroll_up(host.full_page_lines);
        }
        (KeyCode::Char('f' | 'F'), true, false, _) => {
            trace.scroll_down(host.full_page_lines);
        }
        (KeyCode::Up | KeyCode::Char('k'), false, false, false) => {
            let row_count = trace.display_rows().len();
            trace.clamp_selected_row(row_count);
            trace.selected_row = trace.selected_row.saturating_sub(1);
            trace.auto_follow = false;
            trace.ensure_selected_visible = true;
        }
        (KeyCode::Down | KeyCode::Char('j'), false, false, false) => {
            let row_count = trace.display_rows().len();
            if row_count > 0 {
                trace.selected_row = (trace.selected_row + 1).min(row_count - 1);
            }
            trace.auto_follow = false;
            trace.ensure_selected_visible = true;
        }
        (KeyCode::Home, false, false, false) => {
            trace.scroll_to_top();
        }
        (KeyCode::End, false, false, false) | (KeyCode::Char('G'), false, false, _) => {
            trace.scroll_to_bottom();
        }
        (KeyCode::Enter, false, false, false) => {
            let rows = trace.display_rows();
            if !rows.is_empty() {
                trace.drilldown_open = !trace.drilldown_open;
                trace.ensure_selected_visible = true;
            }
        }
        (KeyCode::Right | KeyCode::Char('l'), false, false, false) => {
            expand_selected_row(trace);
        }
        (KeyCode::Left | KeyCode::Char('h'), false, false, false) => {
            collapse_or_close_drilldown(trace);
        }
        (KeyCode::Char('y' | 'c'), false, false, false) => {
            effects.extend(copy_selected_effects(trace));
        }
        (KeyCode::Char('g'), false, false, false) => {
            let target = selected_subagent_target(trace).map(|(thread_id, subagent_id)| {
                TraceActionTarget::JumpToSubagent {
                    thread_id,
                    subagent_id,
                }
            });
            return TraceKeyResult {
                outcome: FeatureEventOutcome::handled(vec![
                    HostEffect::CloseSelf,
                    HostEffect::SyncFocusOut,
                ]),
                target,
            };
        }
        (KeyCode::Char('e'), false, false, false) => {
            effects.extend(export_default_effects(
                trace,
                workspace_base_dir,
                now_epoch_ms(),
            ));
        }
        (KeyCode::Char('f'), false, false, false) => {
            effects.extend(rewind_and_fork_selected_effects(trace, snapshots));
        }
        (KeyCode::Char('s'), false, false, false) => {
            let preselect = selected_snapshot_id(trace, snapshots);
            return TraceKeyResult {
                outcome: FeatureEventOutcome::handled_empty(),
                target: Some(TraceActionTarget::OpenSnapshotsTimeline {
                    thread_id: trace.thread_id.clone(),
                    preselect,
                }),
            };
        }
        _ => {
            effects.push(HostEffect::ShowNotice {
                kind: NoticeKind::Warning,
                message: "Trace inspector is read-only — press Esc to return".to_string(),
                detail: None,
            });
        }
    }

    effects.push(HostEffect::SyncFocusOut);
    TraceKeyResult {
        outcome: FeatureEventOutcome::handled(effects),
        target: None,
    }
}

#[derive(Debug, Default)]
pub struct TraceInspectorFeature {
    state: Option<TraceInspectorState>,
    snapshots: Vec<WorkspaceSnapshot>,
    thread_title: String,
    thread_cwd: Option<String>,
    workspace_dir: Option<PathBuf>,
}

impl TraceInspectorFeature {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(
        &mut self,
        thread_id: impl Into<String>,
        thread_title: impl Into<String>,
        thread_cwd: Option<String>,
    ) {
        let tid = thread_id.into();
        open_or_refresh_trace_state(&mut self.state, &tid);
        self.thread_title = thread_title.into();
        self.workspace_dir = thread_cwd.as_deref().map(PathBuf::from);
        self.thread_cwd = thread_cwd;
    }

    pub fn set_spans(&mut self, thread_id: &str, spans: Vec<ExecutionSpan>) {
        if let Some(ref mut state) = self.state {
            apply_spans_loaded(state, thread_id, spans);
        }
    }

    pub fn apply_span_updated(&mut self, thread_id: &str, span: ExecutionSpan) {
        if let Some(ref mut state) = self.state {
            apply_span_updated(state, thread_id, span);
        }
    }

    pub fn set_snapshots(&mut self, snapshots: Vec<WorkspaceSnapshot>) {
        self.snapshots = snapshots;
    }

    pub fn apply_layout(&mut self, max_scroll: usize, scroll_y: usize) {
        if let Some(ref mut state) = self.state {
            state.apply_layout(max_scroll, scroll_y);
        }
    }

    pub fn state(&self) -> Option<&TraceInspectorState> {
        self.state.as_ref()
    }

    pub fn state_mut(&mut self) -> Option<&mut TraceInspectorState> {
        self.state.as_mut()
    }

    pub fn snapshots(&self) -> &[WorkspaceSnapshot] {
        &self.snapshots
    }
}

impl StageFeatureComponent for TraceInspectorFeature {
    fn descriptor(&self) -> &'static FeatureDescriptor {
        &TRACE_INSPECTOR_DESCRIPTOR
    }

    fn is_active(&self) -> bool {
        self.state.is_some()
    }

    fn close(&mut self) -> Vec<HostEffect> {
        if self.state.take().is_none() {
            return Vec::new();
        }
        vec![
            HostEffect::ClearPaneSelection,
            HostEffect::ResetFocusToComposer,
            HostEffect::SyncFocusOut,
        ]
    }

    fn on_key(&mut self, key: KeyEvent, host: &HostView<'_>) -> FeatureEventOutcome {
        let Some(ref mut state) = self.state else {
            return FeatureEventOutcome::unhandled();
        };
        let mut result = handle_trace_key_with_target(
            state,
            &self.snapshots,
            self.workspace_dir.as_deref(),
            key,
            host,
        );
        if let Some(TraceActionTarget::OpenSnapshotsTimeline { .. }) = result.target {
            result
                .outcome
                .effects
                .push(HostEffect::OpenFeature(FeatureId::TimeTravelSnapshots));
        }
        if result
            .outcome
            .effects
            .iter()
            .any(|effect| matches!(effect, HostEffect::CloseSelf))
        {
            self.state = None;
        }
        result.outcome
    }

    fn on_mouse(&mut self, mouse: MouseEvent, _host: &HostView<'_>) -> FeatureEventOutcome {
        let Some(ref mut state) = self.state else {
            return FeatureEventOutcome::unhandled();
        };
        let outcome = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                FeatureEventOutcome::with_effect(HostEffect::ClearPaneSelection)
            }
            MouseEventKind::ScrollUp => {
                state.scroll_up(3);
                FeatureEventOutcome::handled_empty()
            }
            MouseEventKind::ScrollDown => {
                state.scroll_down(3);
                FeatureEventOutcome::handled_empty()
            }
            _ => FeatureEventOutcome::unhandled(),
        };
        if outcome
            .effects
            .iter()
            .any(|effect| matches!(effect, HostEffect::CloseSelf))
        {
            self.state = None;
        }
        outcome
    }

    fn render(&mut self, f: &mut Frame<'_>, area: Rect, host: &HostView<'_>) {
        let Some(ref mut state) = self.state else {
            return;
        };
        let title = if self.thread_title.is_empty() {
            state.thread_id.as_str()
        } else {
            self.thread_title.as_str()
        };
        let pane_focused = !host.is_split || host.stage_focused;
        let res = render_trace_pane(
            f,
            area,
            TracePaneRenderInput {
                thread_title: title,
                spans: &state.spans,
                snapshots: &self.snapshots,
                expanded_turns: &state.expanded_turns,
                expanded_subagents: &state.expanded_subagents,
                selected_row: state.selected_row,
                drilldown_open: state.drilldown_open,
                scroll_y: state.scroll_y,
                auto_follow: state.auto_follow,
                ensure_selected_visible: state.ensure_selected_visible,
                thread_cwd: self.thread_cwd.clone(),
                now_ms: now_epoch_ms(),
                loading: state.loading,
                capture_lines: false,
                is_focused: pane_focused,
                borders: Borders::ALL,
                theme: host.theme,
            },
        );
        if res.inner_rect.is_some() {
            state.apply_layout(res.max_scroll, res.scroll_y);
        }
    }
}
