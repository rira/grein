mod agent;
mod events;
mod pty;
pub mod race;
mod session;
pub mod snapshot;
pub mod span;

#[cfg(test)]
mod tests;

pub use crate::model::{ThreadKind, ThreadStatus};
pub use crate::profiles::ProfileSummary;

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
