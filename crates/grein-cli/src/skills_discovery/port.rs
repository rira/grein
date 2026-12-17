use std::path::Path;

use grein_core::port::dto::AgentSlashCommand;

pub trait AgentCommandDiscoveryPort: Send + Sync {
    fn discover_commands(
        &self,
        provider_hint: Option<&str>,
        workspace_cwd: Option<&Path>,
    ) -> Vec<AgentSlashCommand>;
}
