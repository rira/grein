mod agent_picker;
mod command_registry;
mod commands;
mod completion;
mod dopamine;
mod editing;
mod history;
mod input;
mod mouse;
mod navigation;
mod palette;
mod permissions;
mod pickers;
mod profiles;
mod quick_switcher;
pub mod render_cache;
mod session_picker;
mod settings_modal;
mod slash_popup;
mod split_mouse;
mod split_ops;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_v0102;
mod threads;
mod transcript_ops;
mod types;
pub mod workspace_label;
mod worktrees;

#[allow(unused_imports)]
pub(crate) use commands::{parse_config_arg, parse_term_cwd};
pub use command_registry::{
    resolve_arg_candidates, resolve_composer_arg_candidates, CommandSpec, COMMAND_SPECS,
};
pub use dopamine::{
    CopyFlashState, DopamineState, TurnMetricsTracker, UnreadBadge, DEFAULT_COPY_FLASH_TTL,
};
pub(crate) use dopamine::write_terminal_escape_if_tty;
pub use palette::{palette_command_specs, PaletteEntry};
#[allow(unused_imports)]
pub(crate) use editing::is_altgr_char;
pub use editing::{line_end, line_start, next_word_boundary, prev_word_boundary};
pub use history::ComposerHistory;
#[allow(unused_imports)]
pub(crate) use pickers::{find_config_option, is_config_option_kind, match_config_choice};
pub(crate) use settings_modal::settings_modal_rows;
pub use threads::{
    active_shell_label, display_thread_title, format_terminal_sidebar_cwd_with_home,
    is_generic_agent_placeholder, normalize_custom_name, shell_label_from_env,
    shorten_terminal_cwd, shorten_terminal_cwd_with_home, thread_display_parts,
    thread_display_parts_with_home,
};
#[allow(unused_imports)]
pub(crate) use transcript_ops::CopyMode;
pub use profiles::{PendingProfileEnterConfirm, ProfilePickerModal};
pub use quick_switcher::{
    QuickSwitcherItem, QuickSwitcherKind, QuickSwitcherMatch, QuickSwitcherModal,
    QuickSwitcherStatus,
};
pub use render_cache::{
    compute_transcript_cache_key, format_done_toast, search_matches_fingerprint,
    theme_fingerprint, SearchHighlightCacheKey, ToastState, TranscriptCacheKey,
    TranscriptRenderCache, DEFAULT_TOAST_TTL,
};
pub use session_picker::SessionPickerModal;
pub use slash_popup::SlashPopupCandidate;
pub use crate::split::{
    PinSlotOption, PinSlotPickerModal, SlotAssignment, SlotId, SlotTarget, SplitLayout,
    SplitPaneSlot, SplitState, MAX_PINNED_PANES,
};
pub use types::{
    ActiveModal, ActiveToolActivity, AgentPickerModal, AnchorItem, App, AppAction, AppConfig,
    AppEvent, AppState, ConfigPickerModal, FocusDirection, FocusPane, FocusedPane, PaneFocus,
    PendingPermission, PendingQuitConfirm, PendingThreadDelete, PendingWorktreeDelete,
    RenamePromptState, SidebarLayoutConfig, SidebarMode, SidebarView, ThreadDisplayParts,
    ThreadItem, TreeAction, TuiError, TuiExitReason, TuiServices, WorktreeAutocompleteItem,
    WorktreeRow,
};
pub use workspace_label::{
    compute_root_agent_sidebar_labels, effective_thread_workspace_path,
    root_workspace_label_with_home, SidebarAgentRowLabels,
};
#[allow(unused_imports)]
pub(crate) use worktrees::{parse_worktree_autocomplete_query, worktree_matches_autocomplete};
pub use worktrees::worktree_display_label;

use std::collections::BTreeSet;
use std::io::IsTerminal;

use crossterm::event::KeyEvent;

impl App {
    pub fn new() -> Self {
        Self::with_services(TuiServices::default())
    }

    pub fn with_services(services: TuiServices) -> Self {
        let sandbox_mode = services.sandbox_mode;
        let attached_to_daemon = services.attached_to_daemon;
        let mut app = Self {
            services,
            sandbox_mode,
            attached_to_daemon,
            ..Self::default()
        };
        app.apply_startup_service_notices();
        app
    }

    pub fn apply_startup_service_notices(&mut self) {
        if let Some((ref client_ver, ref server_ver)) = self.services.server_version_mismatch {
            self.status_notice = Some(format!(
                "Server v{server_ver} differs from client v{client_ver} — /:reload --server to restart"
            ));
        }
    }

    pub fn with_config(config: AppConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    pub fn top_modal(&self) -> Option<ActiveModal> {
        if self.pending_permission.is_some() {
            Some(ActiveModal::Permission)
        } else if self.pending_profile_enter.is_some() {
            Some(ActiveModal::ProfileEnterConfirm)
        } else if self.pending_worktree_delete.is_some() {
            Some(ActiveModal::WorktreeDelete)
        } else if self.pending_thread_delete.is_some() {
            Some(ActiveModal::ThreadDelete)
        } else if self.pending_quit_confirm.is_some() {
            Some(ActiveModal::QuitConfirm)
        } else if self.palette_active {
            Some(ActiveModal::Palette)
        } else if self.theme_picker.is_some() {
            Some(ActiveModal::Settings)
        } else if self.agent_picker.is_some() {
            Some(ActiveModal::AgentPicker)
        } else if self.profile_picker.is_some() {
            Some(ActiveModal::ProfilePicker)
        } else if self.config_picker.is_some() {
            Some(ActiveModal::ConfigPicker)
        } else if self.session_picker.is_some() {
            Some(ActiveModal::SessionPicker)
        } else if self.quick_switcher.is_some() {
            Some(ActiveModal::QuickSwitcher)
        } else if self.pin_slot_picker.is_some() {
            Some(ActiveModal::PinSlotPicker)
        } else if self.show_help_modal {
            Some(ActiveModal::Help)
        } else {
            None
        }
    }

    pub(crate) fn has_active_modal(&self) -> bool {
        self.top_modal().is_some()
    }

    pub(crate) fn clear_pane_selection_dragging(&mut self) {
        if let Some(ref mut sel) = self.pane_selection {
            sel.dragging = false;
        }
    }

    pub(crate) fn prepare_for_modal(&mut self) {
        self.clear_pane_selection_dragging();
        self.pending_g_prefix = false;
        self.rename_prompt = None;
        self.worktree_filter_active = false;
        self.palette_active = false;
        self.palette_input.clear();
        self.palette_cursor = 0;
        self.palette_match_idx = 0;
        self.close_settings_modal_reverting();
        self.agent_picker = None;
        self.profile_picker = None;
        self.config_picker = None;
        self.session_picker = None;
        self.quick_switcher = None;
        self.pin_slot_picker = None;
        self.show_help_modal = false;
        self.help_scroll_offset = 0;
        self.help_filter_active = false;
        self.help_filter_query.clear();
    }

    pub(crate) fn open_help_modal(&mut self) {
        self.prepare_for_modal();
        self.show_help_modal = true;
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
            self.should_quit = true;
            return;
        }
        let mut terminal_ids: BTreeSet<&str> = self
            .thread_meta
            .values()
            .filter(|m| m.kind == grein_core::ThreadKind::Terminal)
            .map(|m| m.thread_id.as_str())
            .collect();
        for id in self.pty_screens.keys() {
            terminal_ids.insert(id.as_str());
        }
        let active_terminals = terminal_ids
            .into_iter()
            .filter(|id| !self.is_terminal_exited(id))
            .count();
        let busy_agents = self
            .thread_statuses
            .values()
            .filter(|s| matches!(s.as_str(), "streaming" | "executing" | "thinking"))
            .count();
        if active_terminals > 0 || busy_agents > 0 {
            self.clear_pane_selection_dragging();
            self.pending_quit_confirm = Some(PendingQuitConfirm {
                active_terminals,
                busy_agents,
            });
        } else {
            self.should_quit = true;
        }
    }
}
