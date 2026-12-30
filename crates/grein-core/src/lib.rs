//! grein-core: Conversation DAG engine, SQLite persistence, and anchor parser.

pub mod anchor;
pub mod blackboard;
pub mod dag;
pub mod error;
pub mod model;
pub mod paths;
pub mod port;
pub mod prefs;
pub mod profiles;
pub mod remote_group;
pub mod review_inbox;
pub mod storage;
pub mod sync;

pub use blackboard::{
    Blackboard, BlackboardCategory, BlackboardEntry, BlackboardEntryId, BlackboardEntryKind,
    BoundedScratchpad, DecisionLandmark, KnowledgeImport, ParsedDecisionLandmark,
};
pub use error::{CoreError, Result};
pub use model::{NodeId, RaceId, ReviewItemId, SnapshotId, ThreadId, ThreadKind};
pub use paths::{
    snapshots_base_dir, snapshots_dir_for_workspace, snapshots_dir_for_workspace_with_base,
};
pub use port::dto::race::*;
pub use port::dto::snapshot::*;
pub use port::dto::span::*;
pub use port::dto::{
    ContextUsage, ImageAttachment, LiveThreadPhase, SubagentSnapshot, SubagentStatus,
    SubagentTranscriptEntry, SubagentTranscriptEntryKind, SubagentTranscriptSnapshot,
    WorktreeDiffStat,
};
pub use port::outbound::{
    AnchorRepository, BlackboardRepository, KvPreferenceStore, LegacyMigrationPort, NodeRepository,
    PreferenceRepository, ProfileRepository, RaceRepository, ReviewInboxRepository,
    SessionRepository, SettingsCodec, SettingsTransferPort, SnapshotRepository, SpanRepository,
    ThreadRepository,
};
pub use prefs::{
    default_prefs_db_path, ChromeVisibilityPrefs, ImportReport, JsonSettingsCodec, SectionPatch,
    SettingsFormat, SettingsPatch, SettingsSnapshot, StageViewPrefs, TomlSettingsCodec,
    UserPrefsStore, DISABLED_STAGE_VIEWS_KEY,
};
pub use profiles::{
    BadgeTone, IsolationBackend, IsolationConfig, McpServerConfig, McpTransport, MountSpec,
    PodmanProfileConfig, ProfileConfig, ProfilePolicyConfig, ProfileSummary, WorkspaceMountMode,
};
pub use remote_group::{GroupTarget, RemoteGroupTarget, RemoteTargetKey};
pub use review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItem, ReviewItemKind, ReviewItemPriority,
    ReviewItemStatus, UpdateReviewItemInput, UpsertReviewItemInput, DEFAULT_REVIEW_INBOX_LIMIT,
    MAX_REVIEW_DEDUPE_KEY_CHARS, MAX_REVIEW_INBOX_LIMIT, MAX_REVIEW_RESOLUTION_NOTE_CHARS,
    MAX_REVIEW_SOURCE_AGENT_CHARS, MAX_REVIEW_SUMMARY_CHARS, MAX_REVIEW_TARGET_CHARS,
    MAX_REVIEW_TITLE_CHARS, MAX_REVIEW_WORKSPACE_ROOT_CHARS,
};
pub use sync::{
    build_context_prompt, synthesize_thread_merge_with_diff_stats, ContextCompiler, ContextPayload,
};
