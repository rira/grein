use crossterm::event::KeyEvent;
use std::io;
use std::sync::Arc;
use thiserror::Error;

use crate::clipboard::ClipboardPort;
use crate::engine_port::{
    PermissionDecisionPayload, PreferencesPort, SideQuestionContextMode, UserPreferencesSnapshot,
};
use crate::link_opener::LinkOpenerPort;
use crate::pager::PagerRunner;
use crate::terminal::TerminalAdapter;

use super::interaction::FocusedPane;

pub(crate) struct NoopPreferencesPort;

#[async_trait::async_trait]
impl PreferencesPort for NoopPreferencesPort {
    async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
        Ok(UserPreferencesSnapshot::default())
    }

    async fn save_theme_preference(&self, _theme: &str) -> io::Result<()> {
        Ok(())
    }

    async fn save_keybinding_preference(&self, _action: &str, _binding: &str) -> io::Result<()> {
        Ok(())
    }

    async fn remove_keybinding_preference(&self, _action: &str) -> io::Result<()> {
        Ok(())
    }

    async fn save_ui_pref(&self, _key: &str, _value: &str) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TuiExitReason {
    #[default]
    Quit,
    Reload,
    ReloadServer,
}

#[derive(Clone)]
pub struct TuiServices {
    pub clipboard: Arc<dyn ClipboardPort>,
    pub pager: Arc<dyn PagerRunner>,
    pub link_opener: Arc<dyn LinkOpenerPort>,
    pub preferences: Arc<dyn PreferencesPort>,
    pub terminal: Arc<dyn TerminalAdapter>,
    pub sandbox_mode: bool,
    pub attached_to_daemon: bool,
    pub remote_host: Option<String>,
    pub server_version_mismatch: Option<(String, String)>,
    pub preference_repo: Option<Arc<dyn grein_core::port::outbound::PreferenceRepository>>,
    has_custom_preferences: bool,
}

impl TuiServices {
    pub(crate) fn from_parts(
        clipboard: Arc<dyn ClipboardPort>,
        pager: Arc<dyn PagerRunner>,
        link_opener: Arc<dyn LinkOpenerPort>,
        preferences: Arc<dyn PreferencesPort>,
        terminal: Arc<dyn TerminalAdapter>,
    ) -> Self {
        Self {
            clipboard,
            pager,
            link_opener,
            preferences,
            terminal,
            sandbox_mode: false,
            attached_to_daemon: false,
            remote_host: None,
            server_version_mismatch: None,
            preference_repo: None,
            has_custom_preferences: false,
        }
    }
    pub fn with_clipboard(mut self, clipboard: Arc<dyn ClipboardPort>) -> Self {
        self.clipboard = clipboard;
        self
    }

    pub fn with_pager(mut self, pager: Arc<dyn PagerRunner>) -> Self {
        self.pager = pager;
        self
    }

    pub fn with_link_opener(mut self, link_opener: Arc<dyn LinkOpenerPort>) -> Self {
        self.link_opener = link_opener;
        self
    }

    pub fn with_preferences(mut self, preferences: Arc<dyn PreferencesPort>) -> Self {
        self.preferences = preferences;
        self.has_custom_preferences = true;
        self
    }

    pub fn with_terminal(mut self, terminal: Arc<dyn TerminalAdapter>) -> Self {
        self.terminal = terminal;
        self
    }

    pub fn with_sandbox_mode(mut self, sandbox_mode: bool) -> Self {
        self.sandbox_mode = sandbox_mode;
        self
    }

    pub fn with_attached_to_daemon(mut self, attached_to_daemon: bool) -> Self {
        self.attached_to_daemon = attached_to_daemon;
        self
    }

    pub fn with_remote_host(mut self, remote_host: Option<String>) -> Self {
        self.remote_host = remote_host
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty());
        self
    }

    pub fn with_server_version_mismatch(mut self, mismatch: Option<(String, String)>) -> Self {
        self.server_version_mismatch = mismatch;
        self
    }

    pub fn with_preference_repo(
        mut self,
        repo: Arc<dyn grein_core::port::outbound::PreferenceRepository>,
    ) -> Self {
        self.preference_repo = Some(repo);
        self
    }

    pub(crate) fn has_custom_preferences(&self) -> bool {
        self.has_custom_preferences
    }
}

impl std::fmt::Debug for TuiServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TuiServices")
            .field("clipboard", &"<dyn ClipboardPort>")
            .field("pager", &"<dyn PagerRunner>")
            .field("link_opener", &"<dyn LinkOpenerPort>")
            .field("preferences", &"<dyn PreferencesPort>")
            .field("terminal", &"<dyn TerminalAdapter>")
            .field("sandbox_mode", &self.sandbox_mode)
            .field("attached_to_daemon", &self.attached_to_daemon)
            .field("remote_host", &self.remote_host)
            .field("server_version_mismatch", &self.server_version_mismatch)
            .field(
                "preference_repo",
                &self
                    .preference_repo
                    .as_ref()
                    .map(|_| "<dyn PreferenceRepository>"),
            )
            .finish()
    }
}

impl PartialEq for TuiServices {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for TuiServices {}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TuiError {
    #[error("Terminal I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for TuiError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppConfig {
    pub poll_interval: std::time::Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    Key(KeyEvent),
    Tick,
    Quit,
    FocusChanged(FocusedPane),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    Scrolled {
        delta: i32,
    },
    None,
    SendPrompt {
        thread_id: String,
        prompt: String,
    },
    RunShell {
        thread_id: String,
        command: String,
    },
    ForkBranch {
        source_thread_id: String,
        title: Option<String>,
    },
    CreateRoot {
        title: Option<String>,
        cwd: Option<String>,
    },
    CreateRootWithProfile {
        title: Option<String>,
        cwd: Option<String>,
        profile_id: Option<String>,
    },
    CreateAgentThread {
        title: Option<String>,
        cwd: Option<String>,
        parent_thread_id: Option<String>,
        agent_provider: Option<String>,
    },
    CreateGroup {
        title: Option<String>,
        parent_thread_id: Option<String>,
    },
    SwitchThreadProvider {
        thread_id: String,
        provider: String,
    },
    RefreshAgentProviders,
    SaveDefaultAgentProvider {
        provider: String,
    },
    SetDefaultProfile(String),
    RenameThread {
        thread_id: String,
        title: String,
    },
    MergeBranch {
        source_thread_id: String,
        target_thread_id: String,
        summary: Option<String>,
    },
    DeleteThread(String),
    CancelTurn {
        thread_id: String,
    },
    ResolvePermission {
        request_id: String,
        approved: bool,
    },
    ResolvePermissionDecision(PermissionDecisionPayload),
    OpenConfigPicker {
        thread_id: String,
        config_id: String,
    },
    SetAgentConfig {
        thread_id: String,
        config_id: String,
        value: String,
        set_default: bool,
    },
    ApplyAgentConfigQuery {
        thread_id: String,
        config_id: String,
        query: String,
        set_default: bool,
    },
    FetchAgentCommands {
        thread_id: String,
    },
    FetchAgentOptions {
        thread_id: String,
    },
    FetchProviderQuota {
        thread_id: Option<String>,
    },
    ListAgentSessions {
        thread_id: String,
        cwd: Option<String>,
    },
    ResumeAgentSession {
        thread_id: String,
        session_id: String,
        cwd: Option<String>,
        title: Option<String>,
    },
    CreateTerminal {
        parent_thread_id: Option<String>,
        title: Option<String>,
        cwd: Option<String>,
        rows: u16,
        cols: u16,
    },
    PtyWrite {
        thread_id: String,
        bytes: Vec<u8>,
    },
    PtyResize {
        thread_id: String,
        rows: u16,
        cols: u16,
    },
    PtySnapshot {
        thread_id: String,
        rows: u16,
        cols: u16,
    },
    PtyScroll {
        thread_id: String,
        delta: isize,
    },
    PtyRestart {
        thread_id: String,
        rows: u16,
        cols: u16,
    },
    EnsureThreadWorktree {
        thread_id: String,
    },
    ListWorktrees,
    SwitchThreadWorktree {
        thread_id: String,
        target_path: String,
    },
    RemoveWorktree {
        path: String,
        force: bool,
    },
    FetchWorktreeDiff {
        path: String,
    },
    FetchWorktreeDiffStats {
        thread_ids: Option<Vec<String>>,
    },
    PruneWorktrees,
    SaveThemePreference {
        theme: String,
    },
    SaveThemeColorOverride {
        token: String,
        value: Option<String>,
    },
    SaveKeybindingPreference {
        action: String,
        binding: String,
    },
    RemoveKeybindingPreference {
        action: String,
    },
    SaveUiPreference {
        key: String,
        value: String,
    },
    SaveChromeVisibility {
        prefs: grein_core::ChromeVisibilityPrefs,
    },
    SaveKeymapProfile {
        profile: Option<String>,
    },
    SaveBangInteractiveShell {
        interactive: bool,
    },
    SetMouseCapture(bool),
    FetchAutocompleteContext {
        cwd: Option<String>,
        generation: u64,
    },
    SendPromptWithAttachments {
        thread_id: String,
        prompt: String,
        attachments: Vec<grein_core::ImageAttachment>,
    },
    EnqueuePrompt {
        thread_id: String,
        prompt: String,
        attachments: Vec<grein_core::ImageAttachment>,
    },
    SteerPrompt {
        thread_id: String,
        prompt: String,
        attachments: Vec<grein_core::ImageAttachment>,
    },
    PopQueuedPrompt {
        thread_id: String,
        queue_id: String,
    },
    EditQueuedPrompt {
        thread_id: String,
        queue_id: String,
        prompt: String,
    },
    ResumeTurnQueue {
        thread_id: String,
    },
    ResetThreadSession {
        thread_id: String,
    },
    SetThreadCwd {
        thread_id: String,
        path: String,
    },
    HydrateSession,
    CopyToClipboard {
        kind: String,
        text: String,
        osc52_copied: bool,
    },
    PasteClipboard {
        prefer_image: bool,
        primary: bool,
    },
    ReadPastedImagePath {
        path: std::path::PathBuf,
        fallback_text: String,
    },
    SubmitSideQuestion {
        thread_id: Option<String>,
        question_id: String,
        prompt: String,
        context_mode: SideQuestionContextMode,
        acp_session_id: Option<String>,
    },
    CloseSideQuestion {
        thread_id: Option<String>,
        acp_session_id: String,
    },
    FetchSubagentTranscript {
        thread_id: String,
        subagent_id: String,
    },
    DismissSubagent {
        thread_id: String,
        subagent_id: String,
    },
    DismissTerminalSubagents {
        thread_id: String,
    },
    FetchExecutionTrace {
        thread_id: String,
    },
    ExportExecutionTrace {
        path: std::path::PathBuf,
        spans: Vec<grein_core::ExecutionSpan>,
    },
    OpenLink {
        url: String,
    },
    StartRace {
        parent_thread_id: String,
        prompt: String,
        racers: Vec<grein_core::RacerSpec>,
    },
    PreflightRaceWinner {
        race_id: grein_core::RaceId,
        winner_thread_id: String,
    },
    ResolveRaceWinner {
        race_id: grein_core::RaceId,
        winner_thread_id: String,
        mode: grein_core::RaceResolutionMode,
        allow_dirty_target: bool,
        prune_losers: bool,
    },
    CancelRace {
        race_id: grein_core::RaceId,
    },
    ListSnapshots {
        thread_id: String,
    },
    CreateSnapshot {
        thread_id: String,
        label: Option<String>,
        pinned: bool,
    },
    PreviewSnapshotDiff {
        snapshot_id: grein_core::SnapshotId,
        compare_to: Option<grein_core::SnapshotId>,
        request_id: u64,
    },
    RewindAndForkSnapshot {
        snapshot_id: grein_core::SnapshotId,
        title: Option<String>,
    },
    RestoreSnapshot {
        snapshot_id: grein_core::SnapshotId,
        restore_conversation: bool,
    },
    SetSnapshotPinned {
        thread_id: String,
        snapshot_id: grein_core::SnapshotId,
        pinned: bool,
    },
    FetchInboxItems,
    AckInboxItem {
        id: String,
    },
    DismissInboxItem {
        id: String,
    },
}

#[cfg(test)]
mod tests {
    use super::TuiServices;

    #[test]
    fn with_remote_host_trims_surrounding_whitespace() {
        let trimmed = TuiServices::default().with_remote_host(Some(" devbox ".into()));
        assert_eq!(trimmed.remote_host.as_deref(), Some("devbox"));
        assert!(format!("{trimmed:?}").contains("remote_host"));
    }

    #[test]
    fn with_remote_host_filters_empty_and_blank_values() {
        assert_eq!(
            TuiServices::default()
                .with_remote_host(Some(String::new()))
                .remote_host,
            None
        );
        assert_eq!(
            TuiServices::default()
                .with_remote_host(Some("   \t ".into()))
                .remote_host,
            None
        );
        assert_eq!(
            TuiServices::default().with_remote_host(None).remote_host,
            None
        );
    }
}
