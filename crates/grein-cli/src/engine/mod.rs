mod client;
mod in_process;
mod ports;
mod reconnect;
mod rpc;
mod socket_client;
mod socket_client_ports;
mod socket_client_race;
mod socket_client_review;
mod socket_client_snapshot;
mod types;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_types;

pub use client::EngineClient;
pub(crate) use in_process::{profile_policy_patch, DefaultPolicyResolver};
pub use in_process::{EngineDependencies, InProcessEngine};
pub use ports::{
    AgentIsolationPort, AgentSessionPort, AgentTurnPort, AutocompleteContextPort, DaemonEngine,
    EngineEventPort, GreinEngine, IsolationBackendKey, PolicyResolverPort, PreparedSpawn,
    ProfileUseCasePort, ProviderQuotaPort, RaceUseCasePort, ReviewInboxPort, ServerInfoPort,
    ShellUseCasePort, SnapshotUseCasePort, TerminalPtyUseCasePort, ThreadUseCasePort,
    WorkspaceRoutingFactory, WorktreeUseCasePort,
};
pub use rpc::dispatch_json_rpc;
pub use socket_client::UnixSocketEngineClient;
pub(crate) use types::parse_typed_id;
pub use types::{
    slugify_anchor, truncate_chars_with_ellipsis, AcpBackendConfig, AgentMetaEntry,
    AgentProviderInfo, EngineError, EngineEvent, EnqueueTurnResult, ImageAttachment,
    PermissionDecisionPayload, ProviderQuotaBucket, ProviderQuotaGroup, ProviderQuotaSnapshot,
    QueuedTurnSummary, RegisteredAgentProvider, RemovedQueuedTurn, SessionSnapshot,
    ShellCommandResult, ThreadQueueSnapshot, ThreadSummary, TranscriptEntry, TurnDispatchResult,
};
