use std::path::{Path, PathBuf};

use grein_acp::{SecurityPolicy, SecurityPolicyPatch};
use grein_core::prefs::normalize_tool_approval_policy_lossy;
use grein_core::profiles::{ProfileConfig, ProfilePolicyConfig};

fn global_policy_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("grein").join("policy.toml"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("grein")
                .join("policy.toml")
        })
}

fn overlay_policy_file(base: &mut SecurityPolicy, path: &Path) {
    let raw = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "failed to read policy.toml");
            return;
        }
    };
    match SecurityPolicy::from_toml_configs(Some(&raw), None) {
        Ok(overlay) => base.merge(overlay),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "ignoring malformed policy.toml");
        }
    }
}

pub fn build_runtime_policy(mode: &str, cwd: &Path) -> SecurityPolicy {
    let mut policy = match normalize_tool_approval_policy_lossy(mode) {
        "ask" => SecurityPolicy::ask_all(),
        "auto" => SecurityPolicy::allow_all(),
        _ => SecurityPolicy::default_safe(),
    };
    if let Some(global_path) = global_policy_path() {
        overlay_policy_file(&mut policy, &global_path);
    }
    overlay_policy_file(&mut policy, &cwd.join(".grein").join("policy.toml"));
    policy
}

pub fn profile_policy_patch(cfg: &ProfilePolicyConfig) -> SecurityPolicyPatch {
    SecurityPolicyPatch {
        allow_read_tools: cfg.allow_read_tools,
        auto_allow_writes_in_worktrees: cfg.auto_allow_writes_in_worktrees,
        allow_all: cfg.allow_all,
        allow_tools: cfg.allow_tools.clone(),
        deny_tools: cfg.deny_tools.clone(),
        allow_commands: cfg.allow_commands.clone(),
        deny_commands: cfg.deny_commands.clone(),
        allowed_command_prefixes: cfg.allowed_command_prefixes.clone(),
    }
}

pub fn build_profile_runtime_policy(
    global_mode: &str,
    cwd: &Path,
    profile: &ProfileConfig,
) -> SecurityPolicy {
    let effective_mode = profile
        .policy
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(global_mode);
    let base = build_runtime_policy(effective_mode, cwd);
    let patch = profile_policy_patch(&profile.policy);
    base.apply_patch(&patch)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BootstrapPolicyResolver;

impl crate::engine::PolicyResolverPort for BootstrapPolicyResolver {
    fn build_runtime_policy(&self, mode: &str, cwd: &Path) -> SecurityPolicy {
        build_runtime_policy(mode, cwd)
    }

    fn build_profile_runtime_policy(
        &self,
        global_mode: &str,
        cwd: &Path,
        profile: &ProfileConfig,
    ) -> SecurityPolicy {
        build_profile_runtime_policy(global_mode, cwd, profile)
    }
}
