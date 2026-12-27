use std::path::{Path, PathBuf};

use grein_acp::AcpSessionOptions;
use grein_core::model::Thread;
use grein_core::profiles::IsolationBackend;

use super::providers::AcpProviderRuntime;
use super::EngineRuntime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClaudeChromeMode {
    Enable,
    Disable,
    Unset,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ClaudeChromeEnv {
    pub grein_override: Option<String>,
    pub claude_env_override: Option<String>,
    pub home_dir: Option<PathBuf>,
    pub claude_config_dir: Option<PathBuf>,
    pub managed_settings_path: Option<PathBuf>,
}

impl ClaudeChromeEnv {
    pub(super) fn from_process_env() -> Self {
        let grein_override = std::env::var("GREIN_CLAUDE_CHROME").ok();
        let claude_env_override = std::env::var("CLAUDE_CODE_ENABLE_CHROME").ok();
        let claude_config_dir = non_empty_env_dir("CLAUDE_CONFIG_DIR");
        let home_dir = non_empty_env_dir("HOME").or_else(|| non_empty_env_dir("USERPROFILE"));
        Self {
            grein_override,
            claude_env_override,
            home_dir,
            claude_config_dir,
            managed_settings_path: Some(default_managed_settings_path()),
        }
    }
}

fn non_empty_env_dir(name: &str) -> Option<PathBuf> {
    let val = std::env::var_os(name)?;
    if val.to_string_lossy().trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(val))
    }
}

fn non_empty_path(path: Option<&Path>) -> Option<&Path> {
    path.filter(|p| !p.as_os_str().is_empty() && !p.to_string_lossy().trim().is_empty())
}

fn default_managed_settings_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/ClaudeCode/managed-settings.json")
    } else if cfg!(target_os = "windows") {
        PathBuf::from(r"C:\Program Files\ClaudeCode\managed-settings.json")
    } else {
        PathBuf::from("/etc/claude-code/managed-settings.json")
    }
}

fn parse_bool_flag(raw: &str) -> Option<bool> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("1")
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("yes")
        || trimmed.eq_ignore_ascii_case("on")
    {
        Some(true)
    } else if trimmed.eq_ignore_ascii_case("0")
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.eq_ignore_ascii_case("no")
        || trimmed.eq_ignore_ascii_case("off")
    {
        Some(false)
    } else {
        None
    }
}

fn read_chrome_enabled_from_json(path: &Path) -> Option<bool> {
    let content = std::fs::read_to_string(path).ok()?;
    let root: serde_json::Value = serde_json::from_str(&content).ok()?;
    root.get("claudeInChromeDefaultEnabled")?.as_bool()
}

fn mode_from_bool(enabled: bool) -> ClaudeChromeMode {
    if enabled {
        ClaudeChromeMode::Enable
    } else {
        ClaudeChromeMode::Unset
    }
}

pub(super) fn resolve_claude_chrome_mode(cwd: &Path, env: &ClaudeChromeEnv) -> ClaudeChromeMode {
    if let Some(enabled) = env.grein_override.as_deref().and_then(parse_bool_flag) {
        return if enabled {
            ClaudeChromeMode::Enable
        } else {
            ClaudeChromeMode::Disable
        };
    }

    if let Some(enabled) = env
        .managed_settings_path
        .as_deref()
        .and_then(read_chrome_enabled_from_json)
    {
        return mode_from_bool(enabled);
    }

    if let Some(enabled) = env.claude_env_override.as_deref().and_then(parse_bool_flag) {
        return mode_from_bool(enabled);
    }

    if let Some(cwd) = non_empty_path(Some(cwd)) {
        if let Some(enabled) =
            read_chrome_enabled_from_json(&cwd.join(".claude").join("settings.local.json"))
        {
            return mode_from_bool(enabled);
        }

        if let Some(enabled) =
            read_chrome_enabled_from_json(&cwd.join(".claude").join("settings.json"))
        {
            return mode_from_bool(enabled);
        }
    }

    let config_dir = non_empty_path(env.claude_config_dir.as_deref());
    let home_dir = non_empty_path(env.home_dir.as_deref());

    let user_settings_path = match (config_dir, home_dir) {
        (Some(cfg_dir), _) => Some(cfg_dir.join("settings.json")),
        (None, Some(home)) => Some(home.join(".claude").join("settings.json")),
        (None, None) => None,
    };
    if let Some(enabled) = user_settings_path
        .as_deref()
        .and_then(read_chrome_enabled_from_json)
    {
        return mode_from_bool(enabled);
    }

    if let Some(cfg_dir) = config_dir {
        if let Some(enabled) = read_chrome_enabled_from_json(&cfg_dir.join(".claude.json")) {
            return mode_from_bool(enabled);
        }
    }

    if let Some(home) = home_dir {
        if let Some(enabled) = read_chrome_enabled_from_json(&home.join(".claude.json")) {
            return mode_from_bool(enabled);
        }
    }

    ClaudeChromeMode::Unset
}

fn extra_arg_for_chrome_mode(mode: ClaudeChromeMode) -> Option<(&'static str, serde_json::Value)> {
    match mode {
        ClaudeChromeMode::Enable => Some(("chrome", serde_json::Value::Null)),
        ClaudeChromeMode::Disable => Some(("no-chrome", serde_json::Value::Null)),
        ClaudeChromeMode::Unset => None,
    }
}

pub(super) fn session_options_for_chrome_mode(mode: ClaudeChromeMode) -> AcpSessionOptions {
    match extra_arg_for_chrome_mode(mode) {
        Some((key, value)) => AcpSessionOptions::default().with_claude_extra_arg(key, value),
        None => AcpSessionOptions::default(),
    }
}

fn is_claude_identifier(kind: &str, id: &str, plugin_id: &str) -> bool {
    kind.eq_ignore_ascii_case("claude")
        || id.eq_ignore_ascii_case("claude")
        || plugin_id.eq_ignore_ascii_case("claude")
}

pub(super) fn is_claude_provider(provider: &AcpProviderRuntime) -> bool {
    is_claude_identifier(&provider.kind, &provider.id, &provider.plugin_id)
}

impl EngineRuntime {
    pub(super) async fn session_options_for_thread(
        &self,
        provider: &AcpProviderRuntime,
        thread: &Thread,
        session_cwd: &Path,
    ) -> AcpSessionOptions {
        if !is_claude_provider(provider) {
            return AcpSessionOptions::default();
        }
        let (_, profile_id) = self.resolve_thread_root_and_profile(thread);
        let cfg = self.resolve_profile_config_or_default(&profile_id);
        if cfg.isolation.backend == IsolationBackend::Podman {
            return AcpSessionOptions::default();
        }
        let env = ClaudeChromeEnv::from_process_env();
        let cwd_buf = session_cwd.to_path_buf();
        let mode = tokio::task::spawn_blocking(move || resolve_claude_chrome_mode(&cwd_buf, &env))
            .await
            .unwrap_or(ClaudeChromeMode::Unset);
        session_options_for_chrome_mode(mode)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write_json(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, body).expect("write json fixture");
    }

    fn test_env(home: &Path) -> ClaudeChromeEnv {
        ClaudeChromeEnv {
            home_dir: Some(home.to_path_buf()),
            ..ClaudeChromeEnv::default()
        }
    }

    #[test]
    fn home_claude_json_enables_chrome_with_null_extra_arg() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cwd = tmp.path().join("repo");
        write_json(
            &home.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );

        let mode = resolve_claude_chrome_mode(&cwd, &test_env(&home));
        assert_eq!(mode, ClaudeChromeMode::Enable);
        assert_eq!(
            extra_arg_for_chrome_mode(mode),
            Some(("chrome", serde_json::Value::Null))
        );
        assert!(!session_options_for_chrome_mode(mode).is_empty());
    }

    #[test]
    fn user_settings_false_overrides_home_claude_json_true() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cwd = tmp.path().join("repo");
        write_json(
            &home.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        write_json(
            &home.join(".claude").join("settings.json"),
            r#"{"claudeInChromeDefaultEnabled": false}"#,
        );

        let mode = resolve_claude_chrome_mode(&cwd, &test_env(&home));
        assert_eq!(mode, ClaudeChromeMode::Unset);
        assert_eq!(extra_arg_for_chrome_mode(mode), None);
        assert!(session_options_for_chrome_mode(mode).is_empty());
    }

    #[test]
    fn project_settings_and_local_override_user_settings() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cwd = tmp.path().join("repo");
        write_json(
            &home.join(".claude").join("settings.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        write_json(
            &cwd.join(".claude").join("settings.json"),
            r#"{"claudeInChromeDefaultEnabled": false}"#,
        );

        let env = test_env(&home);
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Unset
        );

        write_json(
            &cwd.join(".claude").join("settings.local.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Enable
        );
    }

    #[test]
    fn claude_config_dir_takes_precedence_over_home_dot_claude() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cfg_dir = tmp.path().join("custom-claude");
        let cwd = tmp.path().join("repo");
        write_json(
            &home.join(".claude").join("settings.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        write_json(
            &cfg_dir.join("settings.json"),
            r#"{"claudeInChromeDefaultEnabled": false}"#,
        );

        let mut env = test_env(&home);
        env.claude_config_dir = Some(cfg_dir.clone());
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Unset
        );

        fs::remove_file(cfg_dir.join("settings.json")).expect("remove settings");
        write_json(
            &cfg_dir.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled": false}"#,
        );
        write_json(
            &home.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Unset
        );

        write_json(
            &cfg_dir.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Enable
        );
    }

    #[test]
    fn managed_settings_false_blocks_user_and_project_true() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cwd = tmp.path().join("repo");
        let managed = tmp.path().join("managed-settings.json");
        write_json(&managed, r#"{"claudeInChromeDefaultEnabled": false}"#);
        write_json(
            &cwd.join(".claude").join("settings.local.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        write_json(
            &home.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );

        let mut env = test_env(&home);
        env.managed_settings_path = Some(managed);
        env.claude_env_override = Some("1".to_string());
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Unset
        );
    }

    #[test]
    fn grein_override_forces_enable_and_disable() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cwd = tmp.path().join("repo");
        let managed = tmp.path().join("managed-settings.json");
        write_json(&managed, r#"{"claudeInChromeDefaultEnabled": false}"#);

        let mut env = test_env(&home);
        env.managed_settings_path = Some(managed.clone());
        env.grein_override = Some("1".to_string());
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Enable
        );

        write_json(&managed, r#"{"claudeInChromeDefaultEnabled": true}"#);
        env.grein_override = Some("0".to_string());
        let mode = resolve_claude_chrome_mode(&cwd, &env);
        assert_eq!(mode, ClaudeChromeMode::Disable);
        assert_eq!(
            extra_arg_for_chrome_mode(mode),
            Some(("no-chrome", serde_json::Value::Null))
        );
        assert!(!session_options_for_chrome_mode(mode).is_empty());

        env.grein_override = Some(" YES ".to_string());
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Enable
        );
        env.grein_override = Some("Off".to_string());
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Disable
        );
    }

    #[test]
    fn claude_env_override_enables_when_higher_tiers_unset() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cwd = tmp.path().join("repo");
        write_json(
            &cwd.join(".claude").join("settings.local.json"),
            r#"{"claudeInChromeDefaultEnabled": false}"#,
        );

        let mut env = test_env(&home);
        env.claude_env_override = Some("true".to_string());
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Enable
        );

        write_json(
            &cwd.join(".claude").join("settings.local.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        env.claude_env_override = Some("false".to_string());
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Unset
        );
    }

    #[test]
    fn malformed_and_missing_json_fall_through() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cwd = tmp.path().join("repo");
        let managed = tmp.path().join("managed-settings.json");
        write_json(&managed, "{not json");
        write_json(
            &cwd.join(".claude").join("settings.local.json"),
            r#"{"claudeInChromeDefaultEnabled": "yes"}"#,
        );
        write_json(&cwd.join(".claude").join("settings.json"), r#"{}"#);
        write_json(
            &home.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );

        let mut env = test_env(&home);
        env.managed_settings_path = Some(managed);
        env.grein_override = Some("maybe".to_string());
        env.claude_env_override = Some("".to_string());
        env.claude_config_dir = Some(PathBuf::from("   "));
        assert_eq!(
            resolve_claude_chrome_mode(&cwd, &env),
            ClaudeChromeMode::Enable
        );
    }

    #[test]
    fn empty_or_whitespace_cwd_skips_project_settings() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        write_json(
            &home.join(".claude.json"),
            r#"{"claudeInChromeDefaultEnabled": true}"#,
        );
        let env = test_env(&home);
        assert_eq!(
            resolve_claude_chrome_mode(Path::new(""), &env),
            ClaudeChromeMode::Enable
        );
        assert_eq!(
            resolve_claude_chrome_mode(Path::new("   "), &env),
            ClaudeChromeMode::Enable
        );
    }

    #[test]
    fn non_claude_provider_is_rejected_and_claude_variants_match() {
        assert!(!is_claude_identifier("codex", "codex", "codex"));
        assert!(!is_claude_identifier("gemini", "gemini-cli", "google"));
        assert!(is_claude_identifier("Claude", "agent-1", "other"));
        assert!(is_claude_identifier("generic", "claude", "other"));
        assert!(is_claude_identifier("generic", "agent-1", "CLAUDE"));
    }
}
