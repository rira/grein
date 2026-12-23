pub mod driver;
pub mod framing;
pub mod mcp;
pub mod permissions;
pub mod policy;
pub mod protocol;
pub mod runner;
pub mod session;
pub mod stdio;

pub use driver::{
    AcpImageAttachment, AcpSessionOptions, AcpSpawnConfig, AgentDriver, AgentDriverError,
    AgentDriverFactory, AgentLifecycle, PromptExecutor, SessionConfigurator, SessionStore,
};
pub use mcp::{
    filter_supported_mcp_servers, AcpEnvVar, AcpHttpHeader, AcpMcpCapabilities, AcpMcpServer,
};
pub use permissions::{PermissionDecision, ToolInvocationRequest};
pub use policy::{
    PermissionPolicyPort, PolicyConfigDecoder, PolicyDecision, PolicyError, PolicyGate,
    SecurityPolicy, SecurityPolicyBuilder, SecurityPolicyPatch,
};
pub use protocol::{
    AcpConfigChoice, AcpConfigOption, AcpInitializeResult, AcpModeOption, AcpModelOption,
    AcpPermissionOption, AcpPlanEntry, AcpSessionCapabilities, AcpSessionInfo, AcpSessionSummary,
    AcpSlashCommand, AcpUsage, DriverEvent,
};
pub use runner::{SubprocessConfig, SubprocessRunner};
pub use session::{Session, SessionError, SessionId, SessionManager, ThreadId};
pub use stdio::{
    AcpStdioDriver, JsonRpcError, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest,
    JsonRpcResponse, StdioAgentDriverFactory, StdioProcessConfig, StdioProcessRunner,
    StdioRunnerError,
};
