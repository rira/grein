use std::path::{Component, Path, PathBuf};

use crossterm::event::KeyEvent;

pub use super::trace_rows::{build_trace_display_rows, TraceDisplayRow, TraceTurnSummary};
use super::types::{App, AppAction, FocusedPane};
use super::workspace_label::effective_thread_workspace_path;
use crate::engine_port::ExecutionSpan;
pub use crate::features::trace_inspector::TraceInspectorState;
use crate::features::trace_inspector::{
    apply_span_updated, apply_spans_loaded, build_export_effects, export_default_effects,
    handle_trace_key_with_target, open_or_refresh_trace_state, TraceActionTarget,
};
use crate::features::FeatureId;
use crate::split::SlotId;
use crate::status::now_epoch_ms;
use crate::ui::tree::TreeNode;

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
        open_or_refresh_trace_state(&mut self.interaction.trace_inspector, thread_id);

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

    pub fn apply_execution_spans_loaded(&mut self, thread_id: &str, spans: Vec<ExecutionSpan>) {
        if let Some(ref mut trace) = self.interaction.trace_inspector {
            apply_spans_loaded(trace, thread_id, spans);
        }
    }

    pub fn apply_execution_span_updated(&mut self, thread_id: &str, span: ExecutionSpan) {
        if let Some(ref mut trace) = self.interaction.trace_inspector {
            apply_span_updated(trace, thread_id, span);
        }
    }

    pub(super) fn handle_key_trace_inspector(&mut self, key: KeyEvent) -> bool {
        let Some(mut trace) = self.interaction.trace_inspector.take() else {
            return false;
        };
        let result = {
            let host = self.host_view();
            let snapshots = self.snapshots_for_thread(&trace.thread_id);
            let base_dir = self.trace_workspace_base_dir(&trace.thread_id);
            handle_trace_key_with_target(&mut trace, snapshots, Some(&base_dir), key, &host)
        };
        self.interaction.trace_inspector = Some(trace);
        self.apply_host_effects_for(Some(FeatureId::TraceInspector), result.outcome.effects);
        if let Some(target) = result.target {
            match target {
                TraceActionTarget::JumpToSubagent {
                    thread_id,
                    subagent_id,
                } => {
                    self.inspect_subagent(thread_id, subagent_id);
                    if self.split.is_split() {
                        let stage_slot = self.split.stage_slot_id();
                        let _ = self.split.focus_slot(stage_slot);
                        self.interaction.focused_pane = FocusedPane::Transcript;
                    }
                    self.sync_focus_out();
                }
                TraceActionTarget::OpenSnapshotsTimeline {
                    thread_id,
                    preselect,
                } => {
                    self.open_snapshots_timeline(Some(&thread_id), preselect);
                }
            }
        }
        result.outcome.handled
    }

    pub fn export_trace_default(&mut self) {
        let Some(ref trace) = self.interaction.trace_inspector else {
            self.set_persistent_notice("Open /trace before exporting execution spans");
            return;
        };
        let base_dir = self.trace_workspace_base_dir(&trace.thread_id);
        let effects = export_default_effects(trace, Some(&base_dir), now_epoch_ms());
        self.apply_host_effects_for(Some(FeatureId::TraceInspector), effects);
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
        let effects = build_export_effects(trace, path);
        self.apply_host_effects_for(Some(FeatureId::TraceInspector), effects);
    }
}
