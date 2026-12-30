use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{ThreadKind, ThreadStatus};
use crate::profiles::ProfileSummary;
use crate::remote_group::RemoteGroupTarget;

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

/// A single queued prompt summary for a thread.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QueuedTurnSummary {
    pub queue_id: String,
    pub content: String,
    #[serde(default)]
    pub attachment_count: usize,
    #[serde(default)]
    pub created_at_ms: u64,
}

/// Result returned when enqueuing or steering a turn on a thread.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EnqueueTurnResult {
    pub queue_id: String,
    pub started: bool,
}

/// Payload returned when removing a queued turn for recall/editing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RemovedQueuedTurn {
    pub queue_id: String,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<super::agent::ImageAttachment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadQueueSnapshot {
    pub thread_id: String,
    #[serde(default)]
    pub queued_turns: Vec<QueuedTurnSummary>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_user_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_started_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at_ms: Option<u64>,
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
    #[serde(default)]
    pub status: ThreadStatus,
    pub turns: Vec<HydratedTurn>,
    #[serde(default)]
    pub queued_turns: Vec<QueuedTurnSummary>,
    #[serde(default)]
    pub queue_paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_user_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_started_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at_ms: Option<u64>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_target: Option<RemoteGroupTarget>,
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorktreeDiffStat {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub files_changed: usize,
    #[serde(default)]
    pub insertions: usize,
    #[serde(default)]
    pub deletions: usize,
    #[serde(default)]
    pub dirty: bool,
}
