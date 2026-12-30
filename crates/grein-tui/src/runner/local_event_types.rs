use std::collections::HashMap;

use crate::app::PasteTarget;
use crate::engine_port::{
    AgentOptionsSnapshot, AgentProviderInfo, AgentSessionListResult, EnqueueTurnResult,
    ExecutionSpan, HydratedSession, HydratedThread, ProfileSummary, ProviderQuotaSnapshot,
    PtyScreenSnapshot, RemovedQueuedTurn, SubagentSnapshot, SubagentTranscriptSnapshot, ThreadMeta,
    TuiEngineEvent, WorktreeEntry,
};

pub(crate) enum RunnerLocalEvent {
    Engine(TuiEngineEvent),
    OptimisticThreadMeta(ThreadMeta),
    StatusNotice(String),
    AgentProvidersListed(Vec<AgentProviderInfo>),
    ProfilesListed(Vec<ProfileSummary>),
    ProviderSwitched {
        thread_id: String,
        provider: String,
    },
    OpenConfigPicker {
        snapshot: AgentOptionsSnapshot,
        config_id: String,
    },
    ResolveConfigQuery {
        snapshot: AgentOptionsSnapshot,
        config_id: String,
        query: String,
        set_default: bool,
    },
    ConfigApplied {
        snapshot: AgentOptionsSnapshot,
        config_id: String,
        value: String,
        set_default: bool,
    },
    CommandsFetched {
        snapshot: AgentOptionsSnapshot,
    },
    AgentOptionsHydrated {
        snapshot: AgentOptionsSnapshot,
    },
    AgentOptionsFetchFailed {
        thread_id: String,
    },
    ProviderQuotaLoaded {
        thread_id: Option<String>,
        snapshot: Option<ProviderQuotaSnapshot>,
        error: Option<String>,
    },
    AgentSessionsListed {
        thread_id: String,
        result: AgentSessionListResult,
    },
    AgentSessionsListFailed {
        thread_id: String,
        err: String,
    },
    AgentSessionResumed {
        thread: HydratedThread,
        cwd: Option<String>,
    },
    MergeFallback {
        thread_id: String,
        target_thread_id: String,
        summary: Option<String>,
    },
    MergeAborted(String),
    PtySnapshotLoaded {
        thread_id: String,
        snapshot: PtyScreenSnapshot,
    },
    WorktreeReady {
        thread_id: String,
        path: String,
    },
    WorktreesListed(Vec<WorktreeEntry>),
    WorktreesListFailed(String),
    WorktreeSwitched {
        thread_id: String,
        path: String,
    },
    WorktreeRemoved {
        path: String,
    },
    WorktreeDiffLoaded {
        path: String,
        diff: String,
    },
    WorktreeDiffFailed {
        path: String,
        err: String,
    },
    WorktreesPruned(String),
    WorktreeDiffStatsLoaded(Vec<grein_core::WorktreeDiffStat>),
    ThreadCwdChanged {
        thread_id: String,
        path: String,
    },
    AutocompleteContextLoaded {
        cwd: Option<String>,
        generation: u64,
        prompts: Vec<String>,
        files: Vec<String>,
    },
    SessionHydrated {
        session: HydratedSession,
        meta: Vec<ThreadMeta>,
    },
    SessionHydrationFailed {
        err: String,
    },
    ClipboardPasted {
        token: u64,
        target: Option<PasteTarget>,
        prefer_image: bool,
        primary: bool,
        image: Option<grein_core::ImageAttachment>,
        text: Option<String>,
        err: Option<String>,
    },
    SubagentsListed {
        subagents: HashMap<String, Vec<SubagentSnapshot>>,
    },
    SubagentTranscriptLoaded {
        thread_id: String,
        subagent_id: String,
        snapshot: Option<SubagentTranscriptSnapshot>,
        fetch_seq: u64,
        fetch_gen: u64,
        dispatch_id: u64,
    },
    ExecutionTraceLoaded {
        thread_id: String,
        spans: Vec<ExecutionSpan>,
    },
    TurnEnqueueConfirmed {
        thread_id: String,
        raw_prompt: String,
        attachment_count: usize,
        result: EnqueueTurnResult,
    },
    TurnDispatchFailed {
        thread_id: String,
        raw_prompt: String,
        attachment_count: usize,
        err: String,
    },
    PromptEnqueued {
        thread_id: String,
        local_id: Option<String>,
        result: EnqueueTurnResult,
    },
    PromptEnqueueFailed {
        thread_id: String,
        local_id: Option<String>,
        err: String,
    },
    QueuedPromptPopped {
        thread_id: String,
        removed: RemovedQueuedTurn,
    },
    QueuedPromptPopFailed {
        thread_id: String,
        queue_id: String,
        err: String,
    },
    QueuedPromptEditSucceeded {
        thread_id: String,
        queue_id: String,
    },
    QueuedPromptEditFailed {
        thread_id: String,
        queue_id: String,
        prompt: String,
        err: String,
    },
    RacesListed(Vec<grein_core::RaceSnapshot>),
    RaceStarted(Box<grein_core::RaceSnapshot>),
    RaceUpdated(Box<grein_core::RaceSnapshot>),
    RaceResolved(Box<grein_core::ResolveRaceWinnerResult>),
    SnapshotsLoaded {
        thread_id: String,
        snapshots: Vec<grein_core::WorkspaceSnapshot>,
    },
    SnapshotCreated(Box<grein_core::WorkspaceSnapshot>),
    SnapshotDiffLoaded {
        diff: Box<grein_core::SnapshotDiffSummary>,
        request_id: u64,
    },
    SnapshotDiffFailed {
        snapshot_id: grein_core::SnapshotId,
        compare_to: Option<grein_core::SnapshotId>,
        request_id: u64,
        err: String,
    },
    SnapshotRewoundAndForked(Box<grein_core::RewindAndForkResult>),
    SnapshotRestored(Box<grein_core::RestoreSnapshotResult>),
    SnapshotPinUpdated {
        thread_id: String,
        snapshot_id: grein_core::SnapshotId,
        pinned: bool,
    },
    InboxItemsLoaded {
        items: Vec<grein_core::ReviewItem>,
        seed_silently: bool,
    },
    InboxItemResolved {
        item: Box<grein_core::ReviewItem>,
    },
    PastedImagePathResolved {
        target: crate::app::PasteTarget,
        image: Option<grein_core::ImageAttachment>,
        fallback_text: String,
        err: Option<String>,
    },
}
