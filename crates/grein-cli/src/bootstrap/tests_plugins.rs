use std::path::{Path, PathBuf};

use grein_test_util::{TempWorkspace, TestGitRepo};
use serde::Serialize;

use super::plugins::{
    AgyAgentPlugin, ClaudeAgentPlugin, CustomAcpAgentPlugin, GitWorktreePlugin, ShadowCopyPlugin,
};
use super::registry::{AgentPlugin, WorkspacePlugin};
use crate::discovery::{AcpAgent, AcpAgentKind};

#[derive(Serialize)]
struct AgentsManifestFixture {
    agents: Vec<AgentEntryFixture>,
}

#[derive(Serialize)]
struct AgentEntryFixture {
    name: &'static str,
    command: Vec<&'static str>,
}

#[test]
fn agy_and_claude_plugins_build_expected_acp_configs() {
    let cwd = Path::new("/tmp");

    let agy = AgyAgentPlugin::new(Some(PathBuf::from("/usr/bin/agy")), None);
    assert_eq!(agy.kind(), AcpAgentKind::Agy);
    let agy_cfg = agy.acp_backend_config(cwd).expect("agy cfg");
    assert_eq!(agy_cfg.command, "/usr/bin/agy");
    assert_eq!(agy_cfg.args, vec!["acp", "--stdio"]);
    assert_eq!(agy_cfg.auth_method.as_deref(), Some("oauth-personal"));

    let claude = ClaudeAgentPlugin::new(Some(PathBuf::from("/usr/bin/claude")), None);
    assert_eq!(claude.kind(), AcpAgentKind::Claude);
    let claude_cfg = claude.acp_backend_config(cwd).expect("claude cfg");
    assert_eq!(claude_cfg.command, "/usr/bin/claude");
    assert!(claude_cfg.args.is_empty());
    assert_eq!(claude_cfg.auth_method, None);
}

#[test]
fn custom_plugin_bridges_discovery_configuration_and_env() {
    let temp = TempWorkspace::new().expect("temp workspace");
    let cfg_path = temp
        .write_toml(
            "grein.toml",
            &AgentsManifestFixture {
                agents: vec![AgentEntryFixture {
                    name: "my-acp",
                    command: vec!["/opt/my-acp", "--stdio"],
                }],
            },
        )
        .expect("write cfg");

    let resolved =
        CustomAcpAgentPlugin::resolve_from_config(Some(&cfg_path), None).expect("resolve custom");
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].kind(), AcpAgentKind::Custom);
    let cfg = resolved[0].acp_backend_config(temp.path()).expect("cfg");
    assert_eq!(cfg.command, "/opt/my-acp");
    assert_eq!(cfg.args, vec!["--stdio"]);

    let from_env = CustomAcpAgentPlugin::from_env(
        Some("/usr/local/bin/custom-acp".into()),
        Some("--flag1 --flag2".into()),
        Some("api-key".into()),
    )
    .expect("from_env");
    let env_cfg = from_env.acp_backend_config(temp.path()).expect("env cfg");
    assert_eq!(env_cfg.command, "/usr/local/bin/custom-acp");
    assert_eq!(env_cfg.args, vec!["--flag1", "--flag2"]);
    assert_eq!(env_cfg.auth_method.as_deref(), Some("api-key"));
}

#[test]
fn workspace_plugins_detect_git_vs_non_git_cwd() {
    let temp = TempWorkspace::new().expect("temp workspace");
    let non_git = temp.create_dir_all("plain").expect("mkdir plain");
    let git_repo = TestGitRepo::init_empty().expect("init git repo");

    let wt = GitWorktreePlugin::new();
    let shadow = ShadowCopyPlugin::new();
    assert!(wt.supports_cwd(git_repo.path()));
    assert!(!wt.supports_cwd(&non_git));
    assert!(shadow.supports_cwd(&non_git));
    assert!(!shadow.supports_cwd(git_repo.path()));
}

#[test]
fn workspace_plugins_route_git_and_non_git_simultaneously() {
    let temp = TempWorkspace::new().expect("temp workspace");
    let non_git = temp.create_dir_all("plain").expect("mkdir plain");
    let git_repo = TestGitRepo::init().expect("init git repo");

    let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

    let isolator = GitWorktreePlugin::new().workspace_isolator();
    let git_wt = isolator
        .open_thread_worktree(git_repo.path(), "thread-git-plugin", None)
        .expect("git repo must open git worktree");
    assert!(git_wt.join(".git").exists());
    let shadow_ws = isolator
        .open_thread_worktree(&non_git, "thread-shadow-plugin", None)
        .expect("non-git dir must open shadow copy via hybrid router");
    assert!(shadow_ws.is_dir());
    assert!(!shadow_ws.join(".git").exists());

    let shadow_isolator = ShadowCopyPlugin::new().workspace_isolator();
    let git_wt2 = shadow_isolator
        .open_thread_worktree(git_repo.path(), "thread-git-plugin-2", None)
        .expect("git repo via shadow plugin must also route to git worktree");
    assert!(git_wt2.join(".git").exists());
}

#[test]
fn agent_plugins_expose_metadata_and_claude_adapter_args() {
    let cwd = Path::new("/tmp");

    let agy = AgyAgentPlugin::new(Some(PathBuf::from("/usr/bin/agy")), None);
    assert_eq!(agy.short_name(), "agy");
    assert_eq!(agy.display_name(), "Antigravity (agy)");
    assert_eq!(agy.install_hint(), None);

    let claude = ClaudeAgentPlugin::new(Some(PathBuf::from("/usr/bin/claude")), None);
    assert_eq!(claude.short_name(), "claude");
    assert_eq!(claude.display_name(), "Claude Code");
    assert_eq!(
        claude.install_hint().as_deref(),
        Some("npm install -g @agentclientprotocol/claude-agent-acp (or: NIXPKGS_ALLOW_UNFREE=1 nix shell --impure nixpkgs#claude-agent-acp)")
    );
    assert!(claude
        .acp_backend_config(cwd)
        .expect("claude cfg")
        .args
        .is_empty());

    let claude_agent_acp =
        ClaudeAgentPlugin::new(Some(PathBuf::from("/usr/local/bin/claude-agent-acp")), None);
    assert!(claude_agent_acp
        .acp_backend_config(cwd)
        .expect("claude-agent-acp cfg")
        .args
        .is_empty());

    let claude_code_acp =
        ClaudeAgentPlugin::new(Some(PathBuf::from("/usr/local/bin/claude-code-acp")), None);
    assert!(claude_code_acp
        .acp_backend_config(cwd)
        .expect("claude-code-acp cfg")
        .args
        .is_empty());

    let custom_env =
        CustomAcpAgentPlugin::from_env(Some("/usr/local/bin/custom-acp".into()), None, None)
            .expect("from_env");
    assert_eq!(custom_env.short_name(), "custom-acp");
    assert_eq!(custom_env.display_name(), "Custom (custom-acp)");
    assert_eq!(custom_env.install_hint(), None);

    let custom_discovered = CustomAcpAgentPlugin::from_discovered(
        0,
        AcpAgent {
            kind: AcpAgentKind::Custom,
            executable_path: PathBuf::from("/opt/my-acp"),
            args: Vec::new(),
        },
    );
    assert_eq!(custom_discovered.short_name(), "my-acp");
    assert_eq!(custom_discovered.display_name(), "Custom (my-acp)");

    let custom_claude_acp = CustomAcpAgentPlugin::from_discovered(
        1,
        AcpAgent {
            kind: AcpAgentKind::Claude,
            executable_path: PathBuf::from("/opt/bin/claude-agent-acp"),
            args: Vec::new(),
        },
    );
    assert!(custom_claude_acp
        .acp_backend_config(cwd)
        .expect("custom claude cfg")
        .args
        .is_empty());

    let custom_agy_default = CustomAcpAgentPlugin::from_discovered(
        2,
        AcpAgent {
            kind: AcpAgentKind::Agy,
            executable_path: PathBuf::from("/opt/bin/agy"),
            args: Vec::new(),
        },
    );
    assert_eq!(
        custom_agy_default
            .acp_backend_config(cwd)
            .expect("custom agy cfg")
            .args,
        vec!["acp", "--stdio"]
    );

    let custom_agy_override = CustomAcpAgentPlugin::from_discovered(
        3,
        AcpAgent {
            kind: AcpAgentKind::Agy,
            executable_path: PathBuf::from("/opt/bin/agy"),
            args: vec!["--custom-arg".to_string()],
        },
    );
    assert_eq!(
        custom_agy_override
            .acp_backend_config(cwd)
            .expect("custom agy override cfg")
            .args,
        vec!["--custom-arg"]
    );

    let explicit_id =
        CustomAcpAgentPlugin::new("bespoke", AcpAgentKind::Custom, None, Vec::new(), None);
    assert_eq!(explicit_id.short_name(), "bespoke");
    assert_eq!(explicit_id.display_name(), "Custom (bespoke)");
}

#[test]
fn claude_discovery_ignores_plain_claude_and_custom_plugin_preserves_npx_args() {
    let temp = TempWorkspace::new().expect("temp workspace");
    let bin_dir = temp.create_dir_all("bin").expect("mkdir bin");
    temp.write_executable_script("bin/claude", "#!/bin/sh\nexit 0\n")
        .expect("write claude");
    let search_plain = bin_dir.to_string_lossy().into_owned();
    let unavailable = ClaudeAgentPlugin::discover(Some(&search_plain), None);
    assert!(!unavailable.is_available());
    assert_eq!(unavailable.executable_path(), None);
    assert_eq!(unavailable.acp_backend_config(temp.path()), None);

    let adapter_bin = temp
        .write_executable_script("bin/claude-agent-acp", "#!/bin/sh\nexit 0\n")
        .expect("write adapter");
    let available = ClaudeAgentPlugin::discover(Some(&search_plain), None);
    assert!(available.is_available());
    assert_eq!(available.executable_path(), Some(adapter_bin.as_path()));
    assert!(available
        .acp_backend_config(temp.path())
        .expect("adapter cfg")
        .args
        .is_empty());

    let cfg_path = temp
        .write_toml(
            "agents.toml",
            &AgentsManifestFixture {
                agents: vec![AgentEntryFixture {
                    name: "claude",
                    command: vec!["npx", "-y", "@agentclientprotocol/claude-agent-acp"],
                }],
            },
        )
        .expect("write cfg");
    let resolved = CustomAcpAgentPlugin::resolve_from_config(Some(&cfg_path), None)
        .expect("resolve from config");
    assert_eq!(resolved.len(), 1);
    let cfg = resolved[0]
        .acp_backend_config(temp.path())
        .expect("npx cfg");
    assert_eq!(cfg.command, "npx");
    assert_eq!(
        cfg.args,
        vec!["-y", "@agentclientprotocol/claude-agent-acp"]
    );
}

#[test]
fn only_agy_plugin_provides_quota_port_by_default() {
    let agy = AgyAgentPlugin::new(Some(PathBuf::from("/usr/bin/agy")), None);
    assert!(agy.quota_provider().is_some());

    let claude = ClaudeAgentPlugin::new(Some(PathBuf::from("/usr/bin/claude")), None);
    assert!(claude.quota_provider().is_none());

    let custom = CustomAcpAgentPlugin::new("custom", AcpAgentKind::Custom, None, Vec::new(), None);
    assert!(custom.quota_provider().is_none());
}
