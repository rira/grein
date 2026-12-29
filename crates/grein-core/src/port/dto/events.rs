use serde::{Deserialize, Serialize};

use crate::model::{ReviewItemId, SnapshotId};
use crate::review_inbox::ReviewItem;

use super::agent::{
    AgentConfigOption, AgentSlashCommand, ContextUsage, PermissionOption, PlanEntry,
    SideQuestionContextMode, SubagentSnapshot, SubagentTranscriptEntry,
};
use super::pty::PtyScreenSnapshot;
use super::race::RaceSnapshot;
use super::session::{
    HydratedThread, HydratedTurn, QueuedTurnSummary, ThreadMeta, WorktreeDiffStat,
};
use super::snapshot::WorkspaceSnapshot;
use super::span::ExecutionSpan;

/// Live execution phase reported for an active thread or racer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum LiveThreadPhase {
    Cancelling,
    PermissionRequired {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
    },
    RunningTools {
        primary_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default)]
        extra_count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        live_status: Option<String>,
        #[serde(default)]
        elapsed_s: u64,
    },
    Thinking {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snippet: Option<String>,
        #[serde(default)]
        elapsed_s: u64,
    },
    RunningSubagents {
        #[serde(default)]
        count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        primary_activity: Option<String>,
        #[serde(default)]
        elapsed_s: u64,
    },
    Responding {
        #[serde(default)]
        elapsed_s: u64,
    },
    Connecting {
        #[serde(default)]
        elapsed_s: u64,
    },
    WaitingForModel {
        #[serde(default)]
        elapsed_s: u64,
    },
    Stalled {
        #[serde(default)]
        silent_s: u64,
    },
    Error,
    Idle,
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
    UserTurnStarted {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        queue_id: Option<String>,
        user_node_id: String,
        content: String,
        #[serde(default)]
        attachment_count: usize,
    },
    TurnQueueUpdated {
        thread_id: String,
        queued: Vec<QueuedTurnSummary>,
        #[serde(default)]
        paused: bool,
    },
    ThreadTranscriptUpdated {
        thread_id: String,
        turns: Vec<HydratedTurn>,
    },
    StreamChunk {
        thread_id: String,
        content: String,
    },
    TurnCompleted {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        billed_tokens: Option<u64>,
    },
    TurnCancelled {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_reason: Option<String>,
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
    PermissionsCleared {
        thread_id: String,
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
    WorktreeDiffStatsUpdated {
        stats: Vec<WorktreeDiffStat>,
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
    SubagentTranscriptUpdated {
        thread_id: String,
        subagent_id: String,
        seq: u64,
        entries: Vec<SubagentTranscriptEntry>,
        #[serde(default)]
        replace: bool,
        #[serde(default)]
        has_rich_log: bool,
    },
    ExecutionSpanUpdated {
        thread_id: String,
        span: Box<ExecutionSpan>,
    },
    RaceUpdated {
        race: Box<RaceSnapshot>,
    },
    SnapshotCreated {
        snapshot: Box<WorkspaceSnapshot>,
    },
    SnapshotPruned {
        thread_id: String,
        snapshot_ids: Vec<SnapshotId>,
    },
    ReviewItemUpdated {
        item: Box<ReviewItem>,
    },
    ReviewItemRemoved {
        item_id: ReviewItemId,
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
    SideQuestionChunk {
        question_id: String,
        text: String,
        #[serde(default)]
        thought: bool,
    },
    SideQuestionCompleted {
        question_id: String,
        acp_session_id: String,
        answer: String,
        context_mode: SideQuestionContextMode,
    },
    SideQuestionError {
        question_id: String,
        message: String,
    },
    ThreadError {
        thread_id: String,
        message: String,
    },
    Error {
        message: String,
    },
}

impl EngineStreamEvent {
    /// Returns the thread ID when this event represents live ACP turn activity.
    pub fn activity_thread_id(&self) -> Option<&str> {
        match self {
            Self::UserTurnStarted { thread_id, .. }
            | Self::StreamChunk { thread_id, .. }
            | Self::ThoughtChunk { thread_id, .. }
            | Self::ToolInvoked { thread_id, .. }
            | Self::ToolProgress { thread_id, .. }
            | Self::ToolResult { thread_id, .. }
            | Self::ToolActivityUpdated { thread_id, .. }
            | Self::PlanUpdated { thread_id, .. }
            | Self::PermissionRequested {
                thread_id: Some(thread_id),
                ..
            } => Some(thread_id.as_str()),
            Self::ThreadStatusChanged { thread_id, status }
                if matches!(
                    status.as_str(),
                    "waiting" | "streaming" | "executing" | "thinking" | "connecting"
                ) =>
            {
                Some(thread_id.as_str())
            }
            _ => None,
        }
    }
}

pub type TuiEngineEvent = EngineStreamEvent;
