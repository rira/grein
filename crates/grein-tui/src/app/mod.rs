mod actions;
mod agent_picker;
mod bindable_actions;
mod cancel_ux;
mod command_registry;
mod commands;
mod completion;
mod composer_state;
pub mod control_tower;
mod dopamine;
mod editing;
mod feature_host;
mod help_modal;
mod history;
mod input;
mod input_tree;
mod interaction;
mod modal_host;
mod modal_mouse;
mod mouse;
mod mouse_links;
mod mouse_selection;
mod navigation;
mod palette;
mod paste;
mod permissions;
mod pickers;
mod profiles;
pub(crate) mod pty_resize;
mod quick_switcher;
pub mod race_modal;
pub mod race_scorecard;
pub mod render_cache;
mod session_picker;
mod settings_modal;
mod settings_mouse;
mod settings_rows;
mod side_question;
mod slash_popup;
pub mod snapshots;
mod split_mouse;
mod split_ops;
mod stage_overlays;
pub mod stream_reveal;
mod subagent_inspector;
mod subagent_merge;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_v0102;
mod thread_labels;
mod thread_store;
mod threads;
mod threads_format;
pub mod tower_inbox;
pub mod tower_rows;
pub mod trace_inspector;
pub(crate) mod trace_rows;
mod transcript_helpers;
mod transcript_ops;
mod tree_order;
mod types;
mod ui_prefs;
pub mod workspace_label;
mod worktree_panel;
mod worktrees;

pub use crate::split::{
    PinSlotOption, PinSlotPickerModal, SlotAssignment, SlotId, SlotTarget, SplitLayout,
    SplitPaneSlot, SplitState, MAX_PINNED_PANES,
};
pub(crate) use actions::NoopPreferencesPort;
#[allow(unused_imports)]
pub(crate) use cancel_ux::truncate_preview_text;
pub use command_registry::{
    resolve_arg_candidates, resolve_composer_arg_candidates, CommandSpec, COMMAND_SPECS,
};
#[allow(unused_imports)]
pub(crate) use commands::{parse_config_arg, parse_term_cwd};
pub use control_tower::{ArmedProtectedApproval, ControlTowerState, TOWER_APPROVAL_GRACE};
pub(crate) use dopamine::write_terminal_escape_if_tty;
pub use dopamine::{
    CopyFlashState, DopamineState, TurnMetricsTracker, UnreadBadge, DEFAULT_COPY_FLASH_TTL,
    INBOX_NOTIFY_COOLDOWN, MAX_NOTIFIED_INBOX_IDS,
};
#[allow(unused_imports)]
pub(crate) use editing::{is_altgr_char, is_paste_key};
pub use editing::{line_end, line_start, next_word_boundary, prev_word_boundary};
pub use history::ComposerHistory;
pub use modal_host::{PendingActionConfirm, PendingActionKind};
pub use palette::{palette_command_specs, PaletteEntry};
pub(crate) use paste::read_image_from_path_blocking;
pub use permissions::PermissionUiMeta;
#[allow(unused_imports)]
pub(crate) use pickers::{find_config_option, is_config_option_kind, match_config_choice};
pub use profiles::{PendingProfileEnterConfirm, ProfilePickerModal};
pub use quick_switcher::{
    QuickSwitcherItem, QuickSwitcherKind, QuickSwitcherMatch, QuickSwitcherModal,
    QuickSwitcherStatus,
};
pub use race_modal::{RaceLaunchModalState, RaceSlotDraft};
pub use race_scorecard::{ArmedRaceAction, RaceHitRow, RaceScorecardState};
pub use render_cache::{
    compute_transcript_cache_key, compute_transcript_cache_key_with_theme, format_done_toast,
    search_matches_fingerprint, theme_fingerprint, SearchHighlightCacheKey, ToastState,
    TranscriptCacheKey, TranscriptRenderCache, DEFAULT_TOAST_TTL,
};
pub use session_picker::SessionPickerModal;
pub(crate) use settings_rows::{
    is_sidebar_stepper_row, settings_modal_row_specs, settings_modal_rows,
};
pub use side_question::{SideQuestionExchange, SideQuestionModal};
pub use slash_popup::SlashPopupCandidate;
pub use snapshots::{
    ArmedSnapshotAction, ArmedSnapshotActionKind, SnapshotDiffMode, SnapshotHitRow,
    SnapshotsTimelineState,
};
pub use stream_reveal::StreamStyle;
pub(crate) use subagent_merge::merge_entries_into_snapshot;
pub use threads::{
    active_shell_label, display_thread_title, format_terminal_sidebar_cwd_with_home,
    is_generic_agent_placeholder, normalize_custom_name, shell_label_from_env,
    shorten_terminal_cwd, shorten_terminal_cwd_with_home, thread_display_parts,
    thread_display_parts_with_home,
};
pub use trace_inspector::{
    build_trace_display_rows, TraceDisplayRow, TraceInspectorState, TraceTurnSummary,
};
pub use transcript_helpers::sync_thread_blocks_md;
pub(crate) use transcript_helpers::{
    apply_stream_chunk_immediate, ensure_paragraph_break, flush_all_stream_reveal,
    flush_thread_stream_reveal,
};
#[allow(unused_imports)]
pub(crate) use transcript_ops::CopyMode;
pub use tree_order::rebuild_tree_nodes;
pub use types::{
    ActiveModal, ActiveToolActivity, AgentPickerModal, AnchorItem, App, AppAction, AppConfig,
    AppEvent, AppState, ComposerState, ConfigPickerModal, FocusDirection, FocusPane, FocusedPane,
    HelpModalState, InteractionState, ModalHost, OverlayModal, PaletteModalState, PaneFocus,
    PasteModalTag, PasteTarget, PendingPermission, PendingQuitConfirm, PendingThreadDelete,
    PendingWorktreeDelete, RenamePromptState, SidebarLayoutConfig, SidebarMode, SidebarView,
    SubagentInspectorScroll, ThreadDisplayParts, ThreadItem, ThreadStore, TreeAction, TuiError,
    TuiExitReason, TuiServices, UiPrefsState, UrgentModal, WorktreeAutocompleteItem,
    WorktreePanelState, WorktreeRow, SIDEBAR_DEFAULT_FIXED_COLS, SIDEBAR_DEFAULT_FIXED_PCT,
    SIDEBAR_DEFAULT_MAX_PCT, SIDEBAR_DEFAULT_MIN_PCT, SIDEBAR_FIXED_COLS_RANGE,
    SIDEBAR_FIXED_PCT_RANGE, SIDEBAR_MAX_PCT_RANGE, SIDEBAR_MIN_PCT_RANGE,
};
pub use workspace_label::{
    compute_root_agent_sidebar_labels, effective_thread_workspace_path,
    root_workspace_label_with_home, SidebarAgentRowLabels,
};
pub use worktrees::worktree_display_label;
#[allow(unused_imports)]
pub(crate) use worktrees::{parse_worktree_autocomplete_query, worktree_matches_autocomplete};

use std::collections::BTreeSet;
use std::io::IsTerminal;

use crossterm::event::KeyEvent;

impl App {
    pub fn new() -> Self {
        Self::with_services(TuiServices::default())
    }

    pub fn remote_host(&self) -> Option<&str> {
        self.services.remote_host.as_deref()
    }

    pub fn with_services(services: TuiServices) -> Self {
        let sandbox_mode = services.sandbox_mode;
        let attached_to_daemon = services.attached_to_daemon;
        let mut app = Self {
            services,
            attached_to_daemon,
            ..Self::default()
        };
        app.ui_prefs.sandbox_mode = sandbox_mode;
        app.apply_startup_service_notices();
        app
    }

    pub fn apply_startup_service_notices(&mut self) {
        if let Some((ref client_ver, ref server_ver)) = self.services.server_version_mismatch {
            let msg = if let Some(host) = self.remote_host() {
                format!(
                    "Server v{server_ver} on {host} differs from client v{client_ver} — run 'grein daemon restart' on {host}"
                )
            } else {
                format!(
                    "Server v{server_ver} differs from client v{client_ver} — /:reload --server to restart"
                )
            };
            self.interaction.status_notice = Some(msg);
        }
    }

    pub fn with_config(config: AppConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    pub fn top_modal(&self) -> Option<ActiveModal> {
        self.modals.top_modal()
    }

    pub(crate) fn has_active_modal(&self) -> bool {
        self.modals.has_active_modal()
    }

    pub(crate) fn clear_pane_selection_dragging(&mut self) {
        if let Some(ref mut sel) = self.interaction.pane_selection {
            sel.dragging = false;
        }
        self.interaction.suppress_drag_until_up = false;
        self.split.active_divider_drag = None;
    }

    pub(crate) fn prepare_for_modal(&mut self) {
        self.clear_pane_selection_dragging();
        self.interaction.pending_g_prefix = false;
        self.interaction.rename_prompt = None;
        self.worktree_panel.worktree_filter_active = false;
        self.close_side_question_modal();
        self.close_settings_modal_reverting();
        self.modals.prepare_for_overlay();
    }

    pub(crate) fn open_help_modal(&mut self) {
        self.prepare_for_modal();
        self.modals.active = Some(OverlayModal::Help(HelpModalState::default()));
    }

    pub fn is_running(&self) -> bool {
        !self.should_quit
    }

    pub fn should_quit(&self) -> bool {
        self.should_quit
    }

    pub fn quit(&mut self) {
        self.should_quit = true;
    }

    pub fn poll_events(&mut self, timeout: std::time::Duration) -> Result<(), TuiError> {
        if !std::io::stdin().is_terminal() {
            return Ok(());
        }
        if crossterm::event::poll(timeout)? {
            if let crossterm::event::Event::Key(key) = crossterm::event::read()? {
                self.handle_key_event(key);
            }
        }
        Ok(())
    }

    pub fn handle_event(&mut self, event: AppEvent) -> bool {
        match event {
            AppEvent::Key(k) => self.handle_key_event(k),
            AppEvent::Tick => {
                self.tick_count = self.tick_count.wrapping_add(1);
                false
            }
            AppEvent::Quit => {
                self.should_quit = true;
                true
            }
            AppEvent::FocusChanged(pane) => {
                self.set_focus(pane);
                true
            }
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        self.handle_key_event(key)
    }

    pub fn request_quit_with_confirm(&mut self) {
        if self.attached_to_daemon {
            self.set_typed_notice(
                render_cache::StatusNoticeKind::Info,
                "Detached from background server — sessions continue running",
                None,
            );
            self.should_quit = true;
            return;
        }
        let mut terminal_ids: BTreeSet<&str> = self
            .thread_store
            .thread_meta
            .values()
            .filter(|m| m.kind == grein_core::ThreadKind::Terminal)
            .map(|m| m.thread_id.as_str())
            .collect();
        for id in self.thread_store.pty_screens.keys() {
            terminal_ids.insert(id.as_str());
        }
        let active_terminals = terminal_ids
            .into_iter()
            .filter(|id| !self.is_terminal_exited(id))
            .count();
        let mut busy_ids: BTreeSet<&str> = self
            .thread_store
            .thread_statuses
            .iter()
            .filter(|(_, s)| {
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
            .map(|(id, _)| id.as_str())
            .collect();
        for id in self.thread_store.cancelling_threads.keys() {
            busy_ids.insert(id.as_str());
        }
        let busy_agents = busy_ids.len();
        if active_terminals > 0 || busy_agents > 0 {
            self.clear_pane_selection_dragging();
            self.modals.set_quit_confirm(PendingQuitConfirm {
                active_terminals,
                busy_agents,
            });
        } else {
            self.should_quit = true;
        }
    }
}

#[cfg(test)]
mod tests_control_tower;
#[cfg(test)]
mod tests_race;
#[cfg(test)]
mod tests_snapshots;
#[cfg(test)]
mod tests_snapshots_extra;
#[cfg(test)]
mod tests_subagent_inspector;
#[cfg(test)]
mod tests_threads;
#[cfg(test)]
mod tests_tower_inbox;
#[cfg(test)]
mod tests_trace_inspector;
