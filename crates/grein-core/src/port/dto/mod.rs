mod agent;
mod events;
mod pty;
pub mod race;
mod session;
pub mod snapshot;
pub mod span;

#[cfg(test)]
mod tests;

pub use crate::model::{ReviewItemId, ThreadKind, ThreadStatus};
pub use crate::profiles::ProfileSummary;
pub use crate::remote_group::{GroupTarget, RemoteGroupTarget, RemoteTargetKey};
pub use crate::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, ReviewItemKind, ReviewItemPriority,
    ReviewItemStatus, UpdateReviewItemInput, UpsertReviewItemInput, DEFAULT_REVIEW_INBOX_LIMIT,
    MAX_REVIEW_DEDUPE_KEY_CHARS, MAX_REVIEW_INBOX_LIMIT, MAX_REVIEW_RESOLUTION_NOTE_CHARS,
    MAX_REVIEW_SOURCE_AGENT_CHARS, MAX_REVIEW_SUMMARY_CHARS, MAX_REVIEW_TARGET_CHARS,
    MAX_REVIEW_TITLE_CHARS, MAX_REVIEW_WORKSPACE_ROOT_CHARS,
};

pub use agent::{
    AgentConfigChoice, AgentConfigOption, AgentMetaEntry, AgentOptionsSnapshot, AgentProviderInfo,
    AgentSessionListResult, AgentSessionSummary, AgentSlashCommand, ContextUsage, ImageAttachment,
    PermissionDecisionPayload, PermissionDecisionScope, PermissionOption, PlanEntry,
    PlanEntryStatus, ProviderQuotaBucket, ProviderQuotaGroup, ProviderQuotaSnapshot,
    SideQuestionContextMode, SideQuestionDispatchResult, SubagentSnapshot, SubagentStatus,
    SubagentTranscriptEntry, SubagentTranscriptEntryKind, SubagentTranscriptSnapshot,
};
pub use events::{EngineControlEvent, EngineStreamEvent, LiveThreadPhase, TuiEngineEvent};
pub use pty::{PtyCell, PtyColor, PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot};
pub use race::*;
pub use session::{
    EnqueueTurnResult, HydratedSession, HydratedThread, HydratedTurn, QueuedTurnSummary,
    RemovedQueuedTurn, ServerInfo, SessionSnapshot, ShellCommandResult, ThreadMeta,
    ThreadQueueSnapshot, ThreadSummary, TranscriptEntry, TurnDispatchResult,
    UserPreferencesSnapshot, WorktreeDiffStat, WorktreeEntry,
};
pub use snapshot::*;
pub use span::*;
