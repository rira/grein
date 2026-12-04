use std::path::{Path, PathBuf};

use grein_acp::SecurityPolicy;
use grein_core::prefs::normalize_tool_approval_policy_lossy;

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
