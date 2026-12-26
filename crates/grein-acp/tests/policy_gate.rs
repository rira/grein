use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grein_acp::permissions::{PermissionDecision, ToolInvocationRequest};
use grein_acp::policy::{PolicyDecision, PolicyError, PolicyGate, SecurityPolicy};
use grein_acp::session::{SessionId, SessionManager, ThreadId};

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grein-policy-gate-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp wt dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn test_auto_approves_preauthorized_read_tools() {
    let policy = SecurityPolicy::builder().allow_read_tools(true).build();
    let gate = PolicyGate::new(policy);

    let request = ToolInvocationRequest::new(
        "read_file",
        serde_json::json!({
            "Path": "crates/grein-acp/src/lib.rs"
        }),
    );

    let decision = gate.evaluate(&request);
    assert_eq!(decision, PolicyDecision::Allow);
}

#[test]
fn test_approves_allowlisted_command_prefixes() {
    let policy = SecurityPolicy::builder()
        .allowed_command_prefixes(vec!["cargo test".to_string(), "git status".to_string()])
        .build();
    let gate = PolicyGate::new(policy);

    let allowed_request = ToolInvocationRequest::new(
        "run_command",
        serde_json::json!({
            "CommandLine": "cargo test -p grein-acp",
            "toolSummary": "run tests"
        }),
    );

    assert_eq!(gate.evaluate(&allowed_request), PolicyDecision::Allow);

    let unlisted_request = ToolInvocationRequest::new(
        "run_command",
        serde_json::json!({
            "CommandLine": "rm -rf /tmp/test",
            "toolSummary": "delete files"
        }),
    );

    assert_eq!(gate.evaluate(&unlisted_request), PolicyDecision::PromptUser);
}

#[test]
fn test_emits_interactive_permission_decisions_for_unlisted_tools() {
    let policy = SecurityPolicy::default();
    let gate = PolicyGate::new(policy);

    let thread_id = ThreadId::from("branch-dag-1");
    let session_id = SessionId::from("session-alpha");

    let write_request = ToolInvocationRequest::new(
        "write_file",
        serde_json::json!({
            "Path": "crates/grein-acp/src/config.rs",
            "Content": "// updated"
        }),
    );

    assert_eq!(gate.evaluate(&write_request), PolicyDecision::PromptUser);

    gate.record_decision(
        &session_id,
        &thread_id,
        &write_request,
        PermissionDecision::AlwaysSession,
    );

    let subsequent_decision = gate.evaluate_scoped(&session_id, &thread_id, &write_request);
    assert_eq!(subsequent_decision, PolicyDecision::Allow);
}

fn run_command(command_line: &str) -> ToolInvocationRequest {
    ToolInvocationRequest::new(
        "run_command",
        serde_json::json!({ "CommandLine": command_line }),
    )
}

#[test]
fn test_parses_section_header_toml_keys() {
    let toml = r#"
        [permissions]
        auto_allow_read_tools = true
        allow_commands = ["cargo test", "git status*"]
        deny_commands = ["git push*"]

        [worktree]
        auto_allow_writes_in_worktrees = true
    "#;

    let policy = SecurityPolicy::from_toml_configs(Some(toml), None).expect("parsed policy");
    let gate = PolicyGate::new(policy);

    let read_req = ToolInvocationRequest::new("read_file", serde_json::json!({"Path": "a.md"}));
    assert_eq!(gate.evaluate(&read_req), PolicyDecision::Allow);
    assert_eq!(
        gate.evaluate(&run_command("cargo test --lib")),
        PolicyDecision::Allow
    );
    assert_eq!(
        gate.evaluate(&run_command("git status -s")),
        PolicyDecision::Allow
    );
    assert_eq!(
        gate.evaluate(&run_command("git push origin main")),
        PolicyDecision::Deny
    );
}

#[test]
fn test_parses_policy_section_header() {
    let toml = r#"
        [policy]
        allow_commands = ["cargo check"]
    "#;

    let policy = SecurityPolicy::from_toml_configs(Some(toml), None).expect("parsed policy");
    let gate = PolicyGate::new(policy);
    assert_eq!(
        gate.evaluate(&run_command("cargo check -p grein-acp")),
        PolicyDecision::Allow
    );
}

#[test]
fn test_deny_commands_take_precedence_over_allow() {
    let policy = SecurityPolicy::from_toml_configs(
        Some(
            r#"
            [permissions]
            allow_commands = ["git*"]
            deny_commands = ["git push*", "git reset --hard"]
        "#,
        ),
        None,
    )
    .expect("parsed policy");
    let gate = PolicyGate::new(policy);

    assert_eq!(
        gate.evaluate(&run_command("git push --force")),
        PolicyDecision::Deny
    );
    assert_eq!(
        gate.evaluate(&run_command("git reset --hard")),
        PolicyDecision::Deny
    );
    assert_eq!(
        gate.evaluate(&run_command("git log")),
        PolicyDecision::Allow
    );
}

#[test]
fn test_shell_metacharacters_are_never_auto_allowed() {
    let policy = SecurityPolicy::from_toml_configs(
        Some(
            r#"
            [permissions]
            allow_commands = ["cargo test"]
            deny_commands = ["rm*"]
        "#,
        ),
        None,
    )
    .expect("parsed policy");
    let gate = PolicyGate::new(policy);

    let injections = [
        "cargo test && echo hi",
        "cargo test; ls",
        "cargo test || ls",
        "cargo test | cat",
        "cargo test `id`",
        "cargo test $(id)",
        "cargo test > out.txt",
        "cargo test < in.txt",
        "cargo test & ls",
        "cargo test\nls",
    ];
    for injected in injections {
        assert_eq!(
            gate.evaluate(&run_command(injected)),
            PolicyDecision::PromptUser,
            "command must not be auto-allowed: {injected:?}"
        );
    }

    assert_eq!(
        gate.evaluate(&run_command("cargo test && rm -rf /")),
        PolicyDecision::Deny
    );
    assert_eq!(
        gate.evaluate(&run_command("rm -rf / && echo hi")),
        PolicyDecision::Deny
    );
}

#[test]
fn test_legacy_prefixes_also_guarded_and_word_boundary() {
    let policy = SecurityPolicy::builder()
        .allowed_command_prefixes(vec!["cargo test".to_string()])
        .build();
    let gate = PolicyGate::new(policy);

    assert_eq!(
        gate.evaluate(&run_command("cargo test && rm -rf /")),
        PolicyDecision::PromptUser
    );
    assert_eq!(
        gate.evaluate(&run_command("cargo test --lib")),
        PolicyDecision::Allow
    );
    assert_eq!(
        gate.evaluate(&run_command("cargo test_evil")),
        PolicyDecision::PromptUser
    );
}

#[test]
fn test_worktree_auto_allow_writes_requires_isolated_worktree() {
    let policy = SecurityPolicy::from_toml_configs(
        Some(
            r#"
            [worktree]
            auto_allow_writes_in_worktrees = true
        "#,
        ),
        None,
    )
    .expect("parsed policy");
    let gate = PolicyGate::new(policy);

    let plain = ToolInvocationRequest::new("write_file", serde_json::json!({"Path": "a.rs"}));
    assert!(!plain.is_in_isolated_worktree());
    assert!(plain.is_write_tool());
    assert_eq!(gate.evaluate(&plain), PolicyDecision::PromptUser);

    let isolated_without_root = plain.clone().with_isolated_worktree(true);
    assert!(isolated_without_root.is_in_isolated_worktree());
    assert_eq!(
        gate.evaluate(&isolated_without_root),
        PolicyDecision::PromptUser
    );

    let wt_dir = TestDir::new("wt");
    let wt_file = wt_dir.path().join("a.rs");
    let isolated = ToolInvocationRequest::new(
        "write_file",
        serde_json::json!({"Path": wt_file.to_string_lossy()}),
    )
    .with_isolated_worktree(true)
    .with_worktree_root(wt_dir.path());
    assert!(isolated.is_in_isolated_worktree());
    assert_eq!(gate.evaluate(&isolated), PolicyDecision::Allow);
}

#[test]
fn test_allow_once_is_single_use() {
    let gate = PolicyGate::new(SecurityPolicy::default());
    let thread_id = ThreadId::from("branch-once");
    let session_id = SessionId::from("session-once");
    let request = ToolInvocationRequest::new("write_file", serde_json::json!({"Path": "b.rs"}));

    gate.record_decision(
        &session_id,
        &thread_id,
        &request,
        PermissionDecision::AllowOnce,
    );

    assert_eq!(
        gate.evaluate_scoped(&session_id, &thread_id, &request),
        PolicyDecision::Allow
    );
    assert_eq!(
        gate.evaluate_scoped(&session_id, &thread_id, &request),
        PolicyDecision::PromptUser
    );
}

#[test]
fn test_session_multiplexing_maps_dag_branch_threads_to_distinct_sessions() {
    let mut session_manager = SessionManager::new(true);

    let thread_a = ThreadId::from("dag-feature-branch-a");
    let thread_b = ThreadId::from("dag-feature-branch-b");

    let session_a = session_manager
        .get_or_create_session(&thread_a)
        .expect("session A created");
    let session_b = session_manager
        .get_or_create_session(&thread_b)
        .expect("session B created");

    assert_ne!(session_a.id(), session_b.id());
    assert_eq!(session_manager.active_session_count(), 2);

    let resolved_a = session_manager
        .get_session(&thread_a)
        .expect("session A exists");
    assert_eq!(resolved_a.id(), session_a.id());
}

#[test]
fn test_loads_declarative_policy_hierarchy_from_toml() {
    let global_toml = r#"
        allow_read_tools = true
        allowed_command_prefixes = ["cargo check", "git diff"]
    "#;

    let local_toml = r#"
        allowed_command_prefixes = ["cargo test"]
    "#;

    let policy = SecurityPolicy::from_toml_configs(Some(global_toml), Some(local_toml))
        .expect("parsed security policies");

    let gate = PolicyGate::new(policy);

    let read_req =
        ToolInvocationRequest::new("read_file", serde_json::json!({"Path": "README.md"}));
    assert_eq!(gate.evaluate(&read_req), PolicyDecision::Allow);

    let test_req = ToolInvocationRequest::new(
        "run_command",
        serde_json::json!({"CommandLine": "cargo test"}),
    );
    assert_eq!(gate.evaluate(&test_req), PolicyDecision::Allow);

    let diff_req = ToolInvocationRequest::new(
        "run_command",
        serde_json::json!({"CommandLine": "git diff HEAD~1"}),
    );
    assert_eq!(gate.evaluate(&diff_req), PolicyDecision::Allow);
}

#[test]
fn test_preserves_quoted_hashes_and_strips_unquoted_comments() {
    let toml = r##"
        [permissions]
        deny_commands = [
            "echo #danger", # inline comment after double-quoted hash
            'printf #literal', # inline comment after single-quoted hash
            "echo \"#escaped\"",
            "echo \\" # escaped backslash before closing quote
        ]
    "##;

    let policy =
        SecurityPolicy::from_toml_configs(Some(toml), None).expect("quoted hashes must parse");
    assert_eq!(
        policy.deny_commands(),
        &[
            "echo #danger",
            "printf #literal",
            r##"echo "#escaped""##,
            r"echo \",
        ]
    );

    let gate = PolicyGate::new(policy);
    assert_eq!(
        gate.evaluate(&run_command("echo #danger")),
        PolicyDecision::Deny
    );
    assert_eq!(
        gate.evaluate(&run_command("printf #literal")),
        PolicyDecision::Deny
    );
}

#[test]
fn test_rejects_unclosed_multiline_array_at_eof() {
    let toml = "deny_commands = [\n  \"rm -rf /\"\n";
    let err = SecurityPolicy::from_toml_configs(Some(toml), None)
        .expect_err("unclosed multiline array must fail");
    assert!(matches!(err, PolicyError::ParseError(_)));
}

#[test]
fn test_parses_quoted_closing_brackets_in_multiline_arrays() {
    let toml = r#"
        [permissions]
        deny_commands = [
            "test [ -f foo ]",
            'echo [bar]',
            "rm -rf /"
        ]
    "#;

    let policy =
        SecurityPolicy::from_toml_configs(Some(toml), None).expect("quoted brackets must parse");
    assert_eq!(
        policy.deny_commands(),
        &["test [ -f foo ]", "echo [bar]", "rm -rf /"]
    );
}

#[test]
fn test_parses_quoted_commas_in_string_arrays() {
    let toml = r#"
        [permissions]
        deny_commands = ["awk -F, '{print $1}'", 'cut -d, -f1']
    "#;

    let policy =
        SecurityPolicy::from_toml_configs(Some(toml), None).expect("quoted commas must parse");
    assert_eq!(
        policy.deny_commands(),
        &["awk -F, '{print $1}'", "cut -d, -f1"]
    );
}

#[test]
fn test_tool_invocation_request_builders_and_title_command_fallback() {
    let base = ToolInvocationRequest::new("read_file", serde_json::json!({ "Path": "a.rs" }))
        .with_title("echo should_not_be_used");
    assert_eq!(base.kind(), None);
    assert_eq!(base.claude_tool_name(), None);
    assert_eq!(base.title(), Some("echo should_not_be_used"));
    assert_eq!(base.command_line(), None);

    let enriched = ToolInvocationRequest::new("Bash", serde_json::json!({}))
        .with_kind("execute")
        .with_claude_tool_name("Bash")
        .with_title("sed -n '1,80p' src/lib.rs");
    assert_eq!(enriched.kind(), Some("execute"));
    assert_eq!(enriched.claude_tool_name(), Some("Bash"));
    assert_eq!(enriched.kind.as_deref(), Some("execute"));
    assert_eq!(enriched.claude_tool_name.as_deref(), Some("Bash"));
    assert_eq!(enriched.command_line(), None);
    assert_eq!(
        enriched.command_line_for_deny(),
        Some("sed -n '1,80p' src/lib.rs")
    );

    let with_args = ToolInvocationRequest::new(
        "shell",
        serde_json::json!({ "cmd": "git status -s" }),
    )
    .with_title("Check git status");
    assert_eq!(with_args.command_line(), Some("git status -s"));
}

#[test]
fn test_default_safe_preset_broad_matching_pipelines_and_find_guards() {
    let gate = PolicyGate::new(SecurityPolicy::default_safe());

    for req in [
        ToolInvocationRequest::new("read_file", serde_json::json!({})),
        ToolInvocationRequest::new("view_file", serde_json::json!({})),
        ToolInvocationRequest::new("Read", serde_json::json!({})),
        ToolInvocationRequest::new("grep_search", serde_json::json!({})),
        ToolInvocationRequest::new("find_by_name", serde_json::json!({})),
        ToolInvocationRequest::new("unknown_tool", serde_json::json!({})).with_kind("read"),
        ToolInvocationRequest::new("unknown_tool", serde_json::json!({})).with_kind("search"),
        ToolInvocationRequest::new("acp_tool", serde_json::json!({}))
            .with_claude_tool_name("Glob"),
    ] {
        assert_eq!(
            gate.evaluate(&req),
            PolicyDecision::Allow,
            "expected Allow for read-like request {req:?}"
        );
    }

    let edit_non_wt = ToolInvocationRequest::new("edit_file", serde_json::json!({}));
    assert_eq!(gate.evaluate(&edit_non_wt), PolicyDecision::PromptUser);

    let wt_dir = TestDir::new("default-wt");
    let wt_file = wt_dir.path().join("target.rs");
    let wt_params = serde_json::json!({ "Path": wt_file.to_string_lossy() });

    for write_req in [
        ToolInvocationRequest::new("edit_file", wt_params.clone())
            .with_isolated_worktree(true)
            .with_worktree_root(wt_dir.path()),
        ToolInvocationRequest::new("replace_file_content", wt_params.clone())
            .with_isolated_worktree(true)
            .with_worktree_root(wt_dir.path()),
        ToolInvocationRequest::new("multi_replace_file_content", wt_params.clone())
            .with_isolated_worktree(true)
            .with_worktree_root(wt_dir.path()),
        ToolInvocationRequest::new("write_to_file", wt_params.clone())
            .with_isolated_worktree(true)
            .with_worktree_root(wt_dir.path()),
        ToolInvocationRequest::new("acp_write", wt_params.clone())
            .with_kind("edit")
            .with_isolated_worktree(true)
            .with_worktree_root(wt_dir.path()),
        ToolInvocationRequest::new("acp_write", wt_params)
            .with_claude_tool_name("Edit")
            .with_isolated_worktree(true)
            .with_worktree_root(wt_dir.path()),
    ] {
        assert_eq!(
            gate.evaluate(&write_req),
            PolicyDecision::Allow,
            "expected Allow for isolated worktree write {write_req:?}"
        );
    }

    for safe_cmd in [
        ToolInvocationRequest::new(
            "Bash",
            serde_json::json!({ "command": "head -n 20 foo" }),
        )
        .with_kind("execute"),
        ToolInvocationRequest::new(
            "run_command",
            serde_json::json!({ "CommandLine": "cat foo | head -n 20" }),
        ),
        ToolInvocationRequest::new(
            "terminal",
            serde_json::json!({ "cmd": "rg 'foo|bar' crates/" }),
        ),
        ToolInvocationRequest::new(
            "shell",
            serde_json::json!({ "command": "find . -name '*.rs' | wc -l" }),
        ),
        ToolInvocationRequest::new(
            "Bash",
            serde_json::json!({ "command": "git status -s" }),
        )
        .with_kind("execute")
        .with_title("git status -s"),
        ToolInvocationRequest::new(
            "run_command",
            serde_json::json!({ "CommandLine": "nix flake check" }),
        ),
    ] {
        assert_eq!(
            gate.evaluate(&safe_cmd),
            PolicyDecision::Allow,
            "expected Allow for safe command {safe_cmd:?}"
        );
    }

    let title_only_safe = ToolInvocationRequest::new("Bash", serde_json::json!({}))
        .with_kind("execute")
        .with_title("git status -s");
    assert_eq!(gate.evaluate(&title_only_safe), PolicyDecision::PromptUser);

    for unsafe_cmd in [
        "sed -n '1,80p' foo && rm -f foo",
        "sed -n '1,80p' foo; rm -f foo",
        "sed -n '1,80p' foo | rm -f foo",
        "find . -delete",
        "find . -exec rm {} +",
        "find . -execdir cat {} +",
        "ls |",
        "rm -rf /tmp/test",
    ] {
        let req = ToolInvocationRequest::new("Bash", serde_json::json!({ "command": unsafe_cmd }))
            .with_kind("execute");
        assert_eq!(
            gate.evaluate(&req),
            PolicyDecision::PromptUser,
            "expected PromptUser for unsafe command {unsafe_cmd:?}"
        );
    }
}

#[test]
fn test_allow_all_preset_allows_non_denied_and_respects_deny_commands() {
    assert_eq!(SecurityPolicy::ask_all(), SecurityPolicy::default());

    let parsed_default: SecurityPolicy =
        serde_json::from_str("{}").expect("serde default SecurityPolicy");
    assert!(!parsed_default.allow_all);

    let mut policy = SecurityPolicy::allow_all();
    policy.merge(
        SecurityPolicy::builder()
            .deny_commands(vec!["rm -rf*".into(), "git push --force*".into()])
            .build(),
    );
    let gate = PolicyGate::new(policy);

    let arbitrary_tool = ToolInvocationRequest::new("custom_mcp_tool", serde_json::json!({}));
    assert_eq!(gate.evaluate(&arbitrary_tool), PolicyDecision::Allow);

    let arbitrary_cmd = ToolInvocationRequest::new(
        "Bash",
        serde_json::json!({ "command": "python3 -c 'print(1)' && echo done" }),
    )
    .with_kind("execute");
    assert_eq!(gate.evaluate(&arbitrary_cmd), PolicyDecision::Allow);

    let denied_bash = ToolInvocationRequest::new(
        "Bash",
        serde_json::json!({ "command": "rm -rf /tmp/danger" }),
    )
    .with_kind("execute");
    assert_eq!(gate.evaluate(&denied_bash), PolicyDecision::Deny);

    let denied_push = ToolInvocationRequest::new("execute", serde_json::json!({}))
        .with_kind("execute")
        .with_title("git push --force origin main");
    assert_eq!(gate.evaluate(&denied_push), PolicyDecision::Deny);
}

#[test]
fn test_scoped_always_thread_and_session_key_granularity() {
    let gate = PolicyGate::new(SecurityPolicy::ask_all());
    let s1 = SessionId::new("s1");
    let t1 = ThreadId::new("t1");
    let t2 = ThreadId::new("t2");

    let sed_1 = ToolInvocationRequest::new(
        "Bash",
        serde_json::json!({ "command": "sed -n '1,80p' src/a.rs" }),
    )
    .with_kind("execute");
    let sed_2 = ToolInvocationRequest::new(
        "Bash",
        serde_json::json!({ "command": "sed -n '81,160p' src/b.rs" }),
    )
    .with_kind("execute");
    let sed_compound = ToolInvocationRequest::new(
        "Bash",
        serde_json::json!({ "command": "sed -n '1,80p' src/a.rs && rm -f src/a.rs" }),
    )
    .with_kind("execute");

    gate.record_decision(&s1, &t1, &sed_1, PermissionDecision::AlwaysThread);
    assert_eq!(gate.evaluate_scoped(&s1, &t1, &sed_2), PolicyDecision::Allow);
    assert_eq!(
        gate.evaluate_scoped(&s1, &t2, &sed_2),
        PolicyDecision::PromptUser
    );
    assert_eq!(
        gate.evaluate_scoped(&s1, &t1, &sed_compound),
        PolicyDecision::PromptUser
    );

    let git_status_1 = ToolInvocationRequest::new(
        "run_command",
        serde_json::json!({ "CommandLine": "git status -s" }),
    );
    let git_status_2 = ToolInvocationRequest::new(
        "run_command",
        serde_json::json!({ "CommandLine": "git status --porcelain" }),
    );
    let git_push = ToolInvocationRequest::new(
        "run_command",
        serde_json::json!({ "CommandLine": "git push origin main" }),
    );

    gate.record_decision(&s1, &t1, &git_status_1, PermissionDecision::AlwaysSession);
    assert_eq!(
        gate.evaluate_scoped(&s1, &t2, &git_status_2),
        PolicyDecision::Allow
    );
    assert_eq!(
        gate.evaluate_scoped(&s1, &t2, &git_push),
        PolicyDecision::PromptUser
    );
}

#[test]
fn test_live_policy_reload_updates_gate_immediately() {
    use grein_acp::policy::PermissionPolicyPort;
    use std::sync::Arc;

    let gate = Arc::new(PolicyGate::new(SecurityPolicy::ask_all()));
    let port: Arc<dyn PermissionPolicyPort> = gate.clone();

    let s1 = SessionId::new("s1");
    let t1 = ThreadId::new("t1");
    let write_req = ToolInvocationRequest::new("write_file", serde_json::json!({ "Path": "a.rs" }));
    let custom_cmd = ToolInvocationRequest::new(
        "Bash",
        serde_json::json!({ "command": "python3 -c 'print(1)'" }),
    );

    assert_eq!(port.evaluate(&write_req), PolicyDecision::PromptUser);
    assert_eq!(port.evaluate(&custom_cmd), PolicyDecision::PromptUser);

    port.set_policy(SecurityPolicy::allow_all());
    assert_eq!(port.evaluate(&write_req), PolicyDecision::Allow);
    assert_eq!(
        port.evaluate_scoped(&s1, &t1, &custom_cmd),
        PolicyDecision::Allow
    );

    gate.set_policy(SecurityPolicy::default_safe());
    assert_eq!(port.evaluate(&custom_cmd), PolicyDecision::PromptUser);
    let read_req = ToolInvocationRequest::new("Read", serde_json::json!({}));
    assert_eq!(port.evaluate(&read_req), PolicyDecision::Allow);

    let toml_auto = SecurityPolicy::from_toml_configs(
        Some(
            r#"
            [permissions]
            allow_all = true
            deny_commands = ["rm -rf*"]
        "#,
        ),
        None,
    )
    .expect("toml allow_all");
    assert!(toml_auto.allow_all);
    gate.set_policy(toml_auto);
    assert_eq!(port.evaluate(&custom_cmd), PolicyDecision::Allow);
    let denied_cmd = ToolInvocationRequest::new("Bash", serde_json::json!({ "command": "rm -rf /" }));
    assert_eq!(port.evaluate(&denied_cmd), PolicyDecision::Deny);
}
