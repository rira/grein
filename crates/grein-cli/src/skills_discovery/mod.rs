mod fs_provider;
mod port;

use std::collections::HashSet;

use grein_core::port::dto::AgentSlashCommand;

pub use fs_provider::{FsAgentCommandDiscoveryProvider, MAX_DISCOVERED_FILES, MAX_FILE_BYTES};
pub use port::AgentCommandDiscoveryPort;

pub fn merge_available_commands(
    acp: Vec<AgentSlashCommand>,
    discovered: Vec<AgentSlashCommand>,
) -> Vec<AgentSlashCommand> {
    let mut seen = HashSet::new();
    let mut merged = Vec::with_capacity(acp.len() + discovered.len());
    for mut cmd in acp {
        let trimmed = cmd.name.trim().to_string();
        let key = trimmed.trim_start_matches('/').to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        if seen.insert(key) {
            cmd.name = trimmed;
            merged.push(cmd);
        }
    }
    for mut cmd in discovered {
        let trimmed = cmd.name.trim().to_string();
        let key = trimmed.trim_start_matches('/').to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        if seen.insert(key) {
            cmd.name = trimmed;
            merged.push(cmd);
        }
    }
    merged
}
