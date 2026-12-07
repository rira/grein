use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use crate::model::{ThreadKind, ThreadStatus};
pub use crate::profiles::ProfileSummary;

fn default_tool_approval_policy() -> String {
    "safe".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPreferencesSnapshot {
    pub theme: Option<String>,
    pub theme_overrides: BTreeMap<String, String>,
    pub keybindings: BTreeMap<String, String>,
    pub ui: BTreeMap<String, String>,
    #[serde(default = "default_tool_approval_policy")]
    pub tool_approval_policy: String,
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub profiles: Vec<ProfileSummary>,
}

impl Default for UserPreferencesSnapshot {
    fn default() -> Self {
        Self {
            theme: None,
            theme_overrides: BTreeMap::new(),
            keybindings: BTreeMap::new(),
            ui: BTreeMap::new(),
            tool_approval_policy: default_tool_approval_policy(),
            default_profile: None,
            profiles: Vec::new(),
        }
    }
}

/// A single hydrated conversation turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HydratedTurn {
    pub id: String,
    pub role: String,
    pub content: String,
}

/// A hydrated thread with its trunk transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HydratedThread {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub custom_name: Option<String>,
    #[serde(default)]
    pub agent_provider: Option<String>,
    pub turns: Vec<HydratedTurn>,
}

/// Full session snapshot used to seed the TUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HydratedSession {
    pub active_thread_id: String,
    pub threads: Vec<HydratedThread>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub thread_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub custom_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    pub parent_node_id: String,
    #[serde(default)]
    pub active_leaf_id: String,
    pub merged: bool,
    #[serde(default)]
    pub status: ThreadStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub node_id: String,
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub node_count: usize,
    pub thread_count: usize,
    pub threads: Vec<ThreadSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnDispatchResult {
    pub node_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecisionScope {
    Once,
    Always,
    Thread,
    Session,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDecisionPayload {
    pub request_id: String,
    pub allow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<PermissionDecisionScope>,
}

impl PermissionDecisionPayload {
    pub fn simple(request_id: impl Into<String>, allow: bool) -> Self {
        Self {
            request_id: request_id.into(),
            allow,
            option_id: None,
            scope: None,
        }
    }

    pub fn with_option(
        request_id: impl Into<String>,
        allow: bool,
        option_id: Option<String>,
        scope: Option<PermissionDecisionScope>,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            allow,
            option_id,
            scope,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellCommandResult {
    pub command: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub timed_out: bool,
}

/// Structural parent/child metadata for a conversation or terminal thread.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ThreadMeta {
    pub thread_id: String,
    pub parent_thread_id: Option<String>,
    pub inherited_turn_count: usize,
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub kind: ThreadKind,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_remote: Option<String>,
    #[serde(default)]
    pub git_dirty: usize,
    #[serde(default)]
    pub git_added: usize,
    #[serde(default)]
    pub git_deleted: usize,
    #[serde(default)]
    pub custom_name: Option<String>,
    #[serde(default)]
    pub agent_provider: Option<String>,
    #[serde(default)]
    pub workspace_root: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub profile_badge: Option<String>,
    #[serde(default)]
    pub profile_badge_tone: Option<String>,
    #[serde(default)]
    pub profile_prompt_on_enter: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub version: String,
    pub protocol_version: u32,
    pub pid: u32,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorktreeEntry {
    pub repo_root: String,
    pub repo_name: String,
    pub path: String,
    pub branch: Option<String>,
    pub head_short: Option<String>,
    pub is_primary: bool,
    pub is_detached: bool,
    pub is_grein_managed: bool,
    pub dirty_count: usize,
    #[serde(default)]
    pub added_lines: usize,
    #[serde(default)]
    pub deleted_lines: usize,
    pub attached_thread_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PtyMouseMode {
    #[default]
    None,
    Press,
    PressRelease,
    ButtonMotion,
    AnyMotion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PtyMouseEncoding {
    #[default]
    Default,
    Utf8,
    Sgr,
}

/// Terminal foreground/background color captured from VT100 emulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PtyColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

fn is_default_pty_color(color: &PtyColor) -> bool {
    *color == PtyColor::Default
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A single rendered cell inside a live embedded PTY screen snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PtyCell {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub contents: String,
    #[serde(default, skip_serializing_if = "is_default_pty_color")]
    pub fg: PtyColor,
    #[serde(default, skip_serializing_if = "is_default_pty_color")]
    pub bg: PtyColor,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub underline: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub inverse: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_wide_continuation: bool,
}

/// Live virtual terminal screen snapshot streamed from an interactive PTY thread.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PtyScreenSnapshot {
    pub rows: u16,
    pub cols: u16,
    pub cells: Vec<Vec<PtyCell>>,
    pub cursor_row: u16,
    pub cursor_col: u16,
    pub hide_cursor: bool,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub alternate_screen: bool,
    pub exited: bool,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub scrollback_offset: usize,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub row_wrapped: Vec<bool>,
    #[serde(default)]
    pub mouse_protocol_mode: PtyMouseMode,
    #[serde(default)]
    pub mouse_protocol_encoding: PtyMouseEncoding,
}

impl PtyScreenSnapshot {
    /// Extracts clean UTF-8 lines from the visible screen (skipping wide continuations).
    pub fn plain_text(&self) -> String {
        let mut lines: Vec<String> = self
            .cells
            .iter()
            .map(|row| {
                let mut line = String::new();
                for cell in row {
                    if cell.is_wide_continuation {
                        continue;
                    }
                    if cell.contents.is_empty() {
                        line.push(' ');
                    } else {
                        line.push_str(&cell.contents);
                    }
                }
                line.trim_end().to_string()
            })
            .collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines.join("\n")
    }
}

/// Execution lifecycle status of a live subagent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubagentStatus {
    Running,
    Completed,
    Failed,
}

/// Point-in-time snapshot of a subagent running under a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSnapshot {
    pub id: String,
    pub role: String,
    pub agent_type: String,
    pub model: Option<String>,
    pub activity: Option<String>,
    pub status: SubagentStatus,
    pub started_at_ms: u64,
}

/// Selectable option value inside an ACP session config option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// Configurable ACP session property (such as model, thought_level, or mode).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
    pub current_value: String,
    #[serde(default)]
    pub options: Vec<AgentConfigChoice>,
}

/// Agent-advertised slash command or skill exposed by ACP `available_commands_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSlashCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// Available ACP config options and commands for a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentOptionsSnapshot {
    pub thread_id: String,
    #[serde(default)]
    pub config_options: Vec<AgentConfigOption>,
    #[serde(default)]
    pub available_commands: Vec<AgentSlashCommand>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanEntryStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Skipped,
    Failed,
}

impl PlanEntryStatus {
    pub fn parse_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Self::Pending,
            "in_progress" | "inprogress" | "running" | "active" => Self::InProgress,
            "completed" | "done" | "finished" | "success" => Self::Completed,
            "skipped" | "skip" => Self::Skipped,
            "failed" | "error" => Self::Failed,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEntry {
    pub content: String,
    #[serde(default)]
    pub status: PlanEntryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used_tokens: u64,
    pub window_tokens: u64,
}

impl ContextUsage {
    pub fn new(used_tokens: u64, window_tokens: u64) -> Self {
        Self {
            used_tokens,
            window_tokens,
        }
    }

    pub fn percent(&self) -> u8 {
        if self.window_tokens == 0 {
            return 0;
        }
        let pct = (self.used_tokens as u128 * 100) / self.window_tokens as u128;
        pct.min(100) as u8
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub mime_type: String,
    pub data_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMetaEntry {
    pub thread_id: String,
    pub model: Option<String>,
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub config_options: Vec<AgentConfigOption>,
    #[serde(default)]
    pub available_commands: Vec<AgentSlashCommand>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan_entries: Vec<PlanEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProviderInfo {
    pub id: String,
    pub plugin_id: String,
    pub display_name: String,
    pub kind: String,
    pub available: bool,
    #[serde(default)]
    pub executable: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub install_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionSummary {
    pub session_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionListResult {
    pub supported: bool,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub sessions: Vec<AgentSessionSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineControlEvent {
    TurnRecorded { node_id: String },
    ThreadForked { thread_id: String },
    ThreadMerged { thread_id: String },
    PermissionResolved { request_id: String, allow: bool },
}

/// Events streamed from the engine to the TUI using externally-tagged JSON wire encoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineStreamEvent {
    StreamChunk {
        thread_id: String,
        content: String,
    },
    TurnCompleted {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        billed_tokens: Option<u64>,
    },
    ToolInvoked {
        thread_id: String,
        tool_name: String,
        #[serde(default)]
        tool_call_id: Option<String>,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at_ms: Option<u64>,
    },
    ToolProgress {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<String>,
        tool_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_at_ms: Option<u64>,
    },
    ToolResult {
        thread_id: String,
        tool_name: String,
        output: String,
        #[serde(default)]
        tool_call_id: Option<String>,
        #[serde(default)]
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completed_at_ms: Option<u64>,
    },
    PlanUpdated {
        thread_id: String,
        entries: Vec<PlanEntry>,
    },
    PermissionRequested {
        request_id: String,
        description: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<PermissionOption>,
    },
    ThreadStatusChanged {
        thread_id: String,
        status: String,
    },
    ThoughtChunk {
        thread_id: String,
        content: String,
    },
    ThreadCreated {
        thread: HydratedThread,
    },
    ThreadTitleUpdated {
        thread_id: String,
        title: String,
    },
    ThreadCustomNameUpdated {
        thread_id: String,
        #[serde(default)]
        custom_name: Option<String>,
    },
    ThreadMerged {
        thread_id: String,
        target_thread_id: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff_stats: Option<(usize, usize)>,
    },
    ThreadMetadataUpdated {
        meta: Vec<ThreadMeta>,
    },
    ThreadDeleted {
        thread_id: String,
        next_active_thread_id: String,
    },
    AgentMetaUpdated {
        thread_id: String,
        model: Option<String>,
        mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    AgentConfigUpdated {
        thread_id: String,
        config_options: Vec<AgentConfigOption>,
    },
    AgentCommandsUpdated {
        thread_id: String,
        commands: Vec<AgentSlashCommand>,
    },
    ContextUsageUpdated {
        thread_id: String,
        usage: ContextUsage,
    },
    SubagentUpdated {
        thread_id: String,
        subagent: SubagentSnapshot,
    },
    SubagentRemoved {
        thread_id: String,
        subagent_id: String,
    },
    ToolActivityUpdated {
        thread_id: String,
        tool_name: Option<String>,
    },
    ShellOutput {
        thread_id: String,
        command: String,
        stdout: String,
        stderr: String,
        exit_code: i32,
    },
    PtyScreenUpdated {
        thread_id: String,
        snapshot: PtyScreenSnapshot,
    },
    PtyExited {
        thread_id: String,
        exit_code: Option<i32>,
    },
    DaemonDisconnected {
        reason: String,
    },
    DaemonReconnected,
    Error {
        message: String,
    },
}

pub type TuiEngineEvent = EngineStreamEvent;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_cell_compact_json_serializes_blank_to_empty_object_and_roundtrips() {
        let blank = PtyCell::default();
        let blank_json = serde_json::to_string(&blank).expect("serialize blank cell");
        assert_eq!(blank_json, "{}");
        let blank_decoded: PtyCell = serde_json::from_str(&blank_json).expect("decode {}");
        assert_eq!(blank_decoded, blank);

        let legacy_json = r#"{"contents":"","fg":"Default","bg":"Default","bold":false,"italic":false,"underline":false,"inverse":false,"is_wide_continuation":false}"#;
        let legacy_decoded: PtyCell = serde_json::from_str(legacy_json).expect("decode legacy");
        assert_eq!(legacy_decoded, blank);

        let styled = PtyCell {
            contents: "🦀".to_string(),
            fg: PtyColor::Rgb(255, 128, 0),
            bg: PtyColor::Indexed(17),
            bold: true,
            italic: true,
            underline: true,
            inverse: true,
            is_wide_continuation: false,
        };
        let styled_json = serde_json::to_string(&styled).expect("serialize styled");
        assert!(!styled_json.contains("is_wide_continuation"));
        let styled_decoded: PtyCell =
            serde_json::from_str(&styled_json).expect("decode styled");
        assert_eq!(styled_decoded, styled);

        let wide_cont = PtyCell {
            contents: String::new(),
            is_wide_continuation: true,
            ..PtyCell::default()
        };
        let cont_json = serde_json::to_string(&wide_cont).expect("serialize wide cont");
        assert_eq!(cont_json, r#"{"is_wide_continuation":true}"#);
        let cont_decoded: PtyCell = serde_json::from_str(&cont_json).expect("decode wide cont");
        assert_eq!(cont_decoded, wide_cont);
    }

    #[test]
    fn pty_screen_snapshot_compact_serialization_preserves_grid_invariants() {
        let mut cells = vec![vec![PtyCell::default(); 80]; 24];
        cells[0][0] = PtyCell {
            contents: "$".to_string(),
            fg: PtyColor::Indexed(2),
            bold: true,
            ..PtyCell::default()
        };
        cells[0][1] = PtyCell {
            contents: " ".to_string(),
            ..PtyCell::default()
        };
        let snap = PtyScreenSnapshot {
            rows: 24,
            cols: 80,
            cells,
            cursor_row: 0,
            cursor_col: 2,
            ..PtyScreenSnapshot::default()
        };
        let json = serde_json::to_string(&snap).expect("serialize snapshot");
        assert!(
            json.len() < 10_000,
            "expected compact snapshot JSON < 10KB, got {} bytes",
            json.len()
        );
        let decoded: PtyScreenSnapshot = serde_json::from_str(&json).expect("decode snapshot");
        assert_eq!(decoded, snap);
        assert_eq!(decoded.cells.len(), 24);
        assert!(decoded.cells.iter().all(|row| row.len() == 80));
    }

    #[test]
    fn v0120_diff_stats_and_thread_merged_serde_backwards_compat() {
        let legacy_meta: ThreadMeta = serde_json::from_str(
            r#"{"thread_id":"t-1","parent_thread_id":null,"inherited_turn_count":0}"#,
        )
        .expect("decode legacy ThreadMeta");
        assert_eq!(legacy_meta.git_added, 0);
        assert_eq!(legacy_meta.git_deleted, 0);

        let legacy_wt: WorktreeEntry = serde_json::from_str(
            r#"{"repo_root":"/r","repo_name":"r","path":"/r","branch":"main","head_short":null,"is_primary":true,"is_detached":false,"is_grein_managed":false,"dirty_count":1,"attached_thread_ids":[]}"#,
        )
        .expect("decode legacy WorktreeEntry");
        assert_eq!(legacy_wt.added_lines, 0);
        assert_eq!(legacy_wt.deleted_lines, 0);

        let legacy_merged: EngineStreamEvent = serde_json::from_str(
            r#"{"ThreadMerged":{"thread_id":"t-2","target_thread_id":"t-1","summary":"done"}}"#,
        )
        .expect("decode legacy ThreadMerged");
        assert_eq!(
            legacy_merged,
            EngineStreamEvent::ThreadMerged {
                thread_id: "t-2".to_string(),
                target_thread_id: "t-1".to_string(),
                summary: "done".to_string(),
                source_title: None,
                git_branch: None,
                diff_stats: None,
            }
        );
        let legacy_merged_json = serde_json::to_string(&legacy_merged).expect("encode");
        assert!(!legacy_merged_json.contains("source_title"));
        assert!(!legacy_merged_json.contains("git_branch"));
        assert!(!legacy_merged_json.contains("diff_stats"));

        let enriched = EngineStreamEvent::ThreadMerged {
            thread_id: "t-2".to_string(),
            target_thread_id: "t-1".to_string(),
            summary: "done".to_string(),
            source_title: Some("feat-auth".to_string()),
            git_branch: Some("feat/auth".to_string()),
            diff_stats: Some((15, 3)),
        };
        let encoded = serde_json::to_string(&enriched).expect("encode enriched");
        let decoded: EngineStreamEvent = serde_json::from_str(&encoded).expect("decode enriched");
        assert_eq!(decoded, enriched);
    }
}
