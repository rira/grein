pub(crate) mod codec;
mod driver;
pub(crate) mod parser;
mod process;
mod protocol;
mod provider_ext;
mod pump;
mod rpc_client;
mod session_router;
#[cfg(test)]
pub(crate) mod test_bind;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_bugscan;
#[cfg(test)]
mod tests_claude_acp;
#[cfg(test)]
mod tests_driver;
#[cfg(test)]
mod tests_hardening;
#[cfg(test)]
mod tests_subagent_hardening;
#[cfg(test)]
mod tests_transport;
#[cfg(test)]
mod tests_v0102;
#[cfg(test)]
mod tests_v0103;
#[cfg(test)]
mod tests_v08;
#[cfg(test)]
mod tests_ws6_hardening;

use std::sync::{Mutex, MutexGuard};

pub use driver::{AcpStdioDriver, StdioAgentDriverFactory};
pub use process::{StdioProcessConfig, StdioProcessRunner};
pub use protocol::{
    AcpConfigChoice, AcpConfigOption, AcpImageAttachment, AcpInitializeResult, AcpMcpCapabilities,
    AcpModeOption, AcpModelOption, AcpPermissionOption, AcpPlanEntry, AcpSessionCapabilities,
    AcpSessionInfo, AcpSessionOptions, AcpSessionSummary, AcpSlashCommand, AcpSpawnConfig,
    AcpUsage, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent, JsonRpcError,
    JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, StdioRunnerError,
};
pub use rpc_client::JsonRpcTransport;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
