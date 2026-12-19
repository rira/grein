use std::collections::VecDeque;

pub use super::actions::{AppAction, AppConfig, AppEvent, TuiError, TuiExitReason, TuiServices};
pub use super::composer_state::ComposerState;
pub use super::interaction::{
    FocusDirection, FocusPane, FocusedPane, InteractionState, PaneFocus, PasteModalTag,
    PasteTarget, RenamePromptState, SubagentInspectorScroll,
};
pub use super::modal_host::{
    ActiveModal, AgentPickerModal, ConfigPickerModal, HelpModalState, ModalHost, OverlayModal,
    PaletteModalState, PendingQuitConfirm, PendingThreadDelete, UrgentModal,
};
pub use super::race_modal::{RaceLaunchModalState, RaceSlotDraft};
pub use super::race_scorecard::{ArmedRaceAction, RaceHitRow, RaceScorecardState};
pub use super::permissions::PendingPermission;
pub use super::thread_store::{
    ActiveToolActivity, AnchorItem, ThreadDisplayParts, ThreadItem, ThreadStore, TreeAction,
};
pub use super::ui_prefs::{
    SidebarLayoutConfig, SidebarMode, UiPrefsState, SIDEBAR_DEFAULT_FIXED_COLS,
    SIDEBAR_DEFAULT_FIXED_PCT, SIDEBAR_DEFAULT_MAX_PCT, SIDEBAR_DEFAULT_MIN_PCT,
    SIDEBAR_FIXED_COLS_RANGE, SIDEBAR_FIXED_PCT_RANGE, SIDEBAR_MAX_PCT_RANGE,
    SIDEBAR_MIN_PCT_RANGE,
};
pub use super::worktree_panel::{
    PendingWorktreeDelete, SidebarView, WorktreeAutocompleteItem, WorktreePanelState, WorktreeRow,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct App {
    pub thread_store: ThreadStore,
    pub composer: ComposerState,
    pub worktree_panel: WorktreePanelState,
    pub interaction: InteractionState,
    pub ui_prefs: UiPrefsState,
    pub modals: ModalHost,
    pub pending_actions: VecDeque<AppAction>,
    pub config: AppConfig,
    pub services: TuiServices,
    pub should_quit: bool,
    pub exit_reason: TuiExitReason,
    pub attached_to_daemon: bool,
    pub daemon_disconnected: Option<String>,
    pub tick_count: u64,
    pub render_cache: super::render_cache::TranscriptRenderCache,
    pub toast: super::render_cache::ToastState,
    pub dopamine: super::dopamine::DopamineState,
    pub split: crate::split::SplitState,
}

impl App {
    pub fn cached_home_dir(&self) -> Option<&str> {
        self.ui_prefs.cached_home_dir.as_deref()
    }

    pub fn cached_shell_label(&self) -> &str {
        &self.ui_prefs.cached_shell_label
    }

    pub fn cached_initial_cwd(&self) -> Option<&str> {
        self.ui_prefs.cached_initial_cwd.as_deref()
    }

    pub fn is_palette_active(&self) -> bool {
        self.modals.is_palette_active()
    }

    pub fn is_help_active(&self) -> bool {
        self.modals.is_help_active()
    }

    pub fn quick_switcher(&self) -> Option<&super::quick_switcher::QuickSwitcherModal> {
        self.modals.quick_switcher()
    }

    pub fn theme_picker(&self) -> Option<&crate::theme::ThemePickerModal> {
        self.modals.settings()
    }

    pub fn agent_picker(&self) -> Option<&AgentPickerModal> {
        self.modals.agent_picker()
    }

    pub fn profile_picker(&self) -> Option<&super::profiles::ProfilePickerModal> {
        self.modals.profile_picker()
    }

    pub fn config_picker(&self) -> Option<&ConfigPickerModal> {
        self.modals.config_picker()
    }

    pub fn session_picker(&self) -> Option<&super::session_picker::SessionPickerModal> {
        self.modals.session_picker()
    }

    pub fn pin_slot_picker(&self) -> Option<&crate::split::PinSlotPickerModal> {
        self.modals.pin_slot_picker()
    }

    pub fn active_permission(&self) -> Option<&PendingPermission> {
        self.modals.active_permission()
    }

    pub fn race_launch(&self) -> Option<&RaceLaunchModalState> {
        self.modals.race_launch()
    }
}

pub type AppState = App;
