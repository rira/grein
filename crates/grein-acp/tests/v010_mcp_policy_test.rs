use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use grein_acp::{
    filter_supported_mcp_servers, AcpEnvVar, AcpHttpHeader, AcpMcpCapabilities, AcpMcpServer,
    AcpStdioDriver, AgentDriver, PermissionDecision, PolicyDecision, PolicyGate, SecurityPolicy,
    SecurityPolicyPatch, SessionId, StdioProcessConfig, StdioProcessRunner, ThreadId,
    ToolInvocationRequest,
};
use serde_json::json;

struct TempTestDir {
    dir: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let unique = format!(
            "grein-v010-acp-{}-{}-{}",
            std::process::id(),
            label,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self { dir }
    }

    fn write_executable_sh(&self, name: &str, body: &str) -> PathBuf {
        let path = self.dir.join(name);
        fs::write(&path, body).expect("write script");
        let mut perms = fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod +x");
        path
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn acp_mcp_server_json_serialization_and_roundtrip() {
    let stdio = AcpMcpServer::Stdio {
        name: "fs".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into()],
        env: vec![AcpEnvVar {
            name: "MCP_ROOT".into(),
            value: "/workspace".into(),
        }],
    };
    let stdio_val = serde_json::to_value(&stdio).expect("serialize stdio");
    assert_eq!(
        stdio_val,
        json!({
            "name": "fs",
            "command": "npx",
            "args": ["-y", "@modelcontextprotocol/server-filesystem"],
            "env": [{"name": "MCP_ROOT", "value": "/workspace"}]
        })
    );
    assert!(
        stdio_val.get("type").is_none(),
        "ACP v1 stdio mcpServer must not emit a `type` field: {stdio_val}"
    );
    assert_eq!(
        serde_json::from_value::<AcpMcpServer>(stdio_val).expect("roundtrip stdio"),
        stdio
    );

    let http = AcpMcpServer::Http {
        name: "remote-http".into(),
        url: "https://mcp.example.com/rpc".into(),
        headers: vec![AcpHttpHeader {
            name: "Authorization".into(),
            value: "Bearer secret".into(),
        }],
    };
    let http_val = serde_json::to_value(&http).expect("serialize http");
    assert_eq!(
        http_val,
        json!({
            "type": "http",
            "name": "remote-http",
            "url": "https://mcp.example.com/rpc",
            "headers": [{"name": "Authorization", "value": "Bearer secret"}]
        })
    );
    assert_eq!(
        serde_json::from_value::<AcpMcpServer>(http_val).expect("roundtrip http"),
        http
    );

    let sse = AcpMcpServer::Sse {
        name: "remote-sse".into(),
        url: "https://mcp.example.com/sse".into(),
        headers: vec![],
    };
    let sse_val = serde_json::to_value(&sse).expect("serialize sse");
    assert_eq!(
        sse_val,
        json!({
            "type": "sse",
            "name": "remote-sse",
            "url": "https://mcp.example.com/sse",
            "headers": []
        })
    );
    assert_eq!(
        serde_json::from_value::<AcpMcpServer>(sse_val).expect("roundtrip sse"),
        sse
    );

    // Defaults when optional arrays omitted on input
    let minimal_stdio: AcpMcpServer =
        serde_json::from_value(json!({"name": "min", "command": "mcp-bin"}))
            .expect("minimal stdio");
    assert_eq!(
        minimal_stdio,
        AcpMcpServer::Stdio {
            name: "min".into(),
            command: "mcp-bin".into(),
            args: vec![],
            env: vec![],
        }
    );

    assert!(
        serde_json::from_value::<AcpMcpServer>(json!({
            "type": "websocket",
            "name": "bad",
            "command": "mcp-bin"
        }))
        .is_err(),
        "non-stdio type tag must not fall back to Stdio"
    );
    assert!(
        serde_json::from_value::<AcpMcpServer>(json!({
            "type": "http",
            "name": "bad-http",
            "command": "mcp-bin"
        }))
        .is_err(),
        "invalid http payload must not fall back to Stdio"
    );
}

#[test]
fn filter_supported_mcp_servers_respects_capabilities_or_unknown() {
    let servers = vec![
        AcpMcpServer::Stdio {
            name: "local".into(),
            command: "mcp-local".into(),
            args: vec![],
            env: vec![],
        },
        AcpMcpServer::Http {
            name: "http-srv".into(),
            url: "https://a.test/mcp".into(),
            headers: vec![],
        },
        AcpMcpServer::Sse {
            name: "sse-srv".into(),
            url: "https://b.test/sse".into(),
            headers: vec![],
        },
    ];

    // Unknown capabilities keep all transports
    assert_eq!(filter_supported_mcp_servers(&servers, None), servers);

    // Explicit http-only capability keeps stdio + http, drops sse
    let http_only = AcpMcpCapabilities {
        http: true,
        sse: false,
    };
    let filtered = filter_supported_mcp_servers(&servers, Some(&http_only));
    assert_eq!(filtered.len(), 2);
    assert!(matches!(filtered[0], AcpMcpServer::Stdio { .. }));
    assert!(matches!(filtered[1], AcpMcpServer::Http { .. }));

    // Explicit stdio-only capability drops both http and sse
    let stdio_only = AcpMcpCapabilities::default();
    let filtered_stdio = filter_supported_mcp_servers(&servers, Some(&stdio_only));
    assert_eq!(filtered_stdio.len(), 1);
    assert!(matches!(filtered_stdio[0], AcpMcpServer::Stdio { .. }));
}

#[tokio::test]
async fn stdio_driver_parses_mcp_capabilities_and_sends_mcp_servers_in_session_new() {
    let temp = TempTestDir::new("mcp-stdio");
    let capture_path = temp.path("captured.jsonl");
    let script = format!(
        r#"#!/bin/sh
LOG="{capture}"
while IFS= read -r line; do
    printf '%s\n' "$line" >> "$LOG"
    rest=${{line#*\"id\":}}
    id=${{rest%%,*}}
    id=${{id%%\}}*}}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"fake-sh","version":"0.1.0"}},"agentCapabilities":{{"mcpCapabilities":{{"http":true,"sse":false}},"_meta":{{"antigravity":{{"systemPrompt":{{"append":true}}}}}}}}}}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"sess-mcp-1"}}}}\n' "$id"
            ;;
    esac
done
"#,
        capture = capture_path.to_string_lossy()
    );
    let script_path = temp.write_executable_sh("fake_acp.sh", &script);

    let config = StdioProcessConfig::new(script_path.to_string_lossy().into_owned(), Vec::<String>::new());
    let runner = StdioProcessRunner::spawn(config).await.expect("spawn sh");
    let driver = AcpStdioDriver::new(runner);

    let init = driver.initialize().await.expect("initialize");
    assert_eq!(
        init.mcp_capabilities,
        Some(AcpMcpCapabilities {
            http: true,
            sse: false,
        })
    );
    assert!(init.supports_system_prompt_append);

    let servers = vec![
        AcpMcpServer::Stdio {
            name: "prod_ro".into(),
            command: "pg-mcp".into(),
            args: vec!["--readonly".into()],
            env: vec![AcpEnvVar {
                name: "DB_ENV".into(),
                value: "prod".into(),
            }],
        },
        AcpMcpServer::Http {
            name: "docs".into(),
            url: "https://docs.example.com/mcp".into(),
            headers: vec![AcpHttpHeader {
                name: "X-Api-Key".into(),
                value: "k123".into(),
            }],
        },
        AcpMcpServer::Sse {
            name: "legacy_sse".into(),
            url: "https://legacy.example.com/sse".into(),
            headers: vec![],
        },
    ];
    let supported = filter_supported_mcp_servers(&servers, init.mcp_capabilities.as_ref());
    assert_eq!(supported.len(), 2);

    let info = AgentDriver::new_session_with_mcp(
        &driver,
        Path::new("/tmp/repo"),
        Some("Use readonly tools only."),
        &supported,
    )
    .await
    .expect("new_session_with_mcp");
    assert_eq!(info.session_id, "sess-mcp-1");

    // Also verify default new_session sends empty mcpServers
    let info2 = AgentDriver::new_session(&driver, Path::new("/tmp/repo"), None)
        .await
        .expect("new_session");
    assert_eq!(info2.session_id, "sess-mcp-1");

    let _ = driver.shutdown().await;
    tokio::time::sleep(Duration::from_millis(20)).await;

    let captured = fs::read_to_string(&capture_path).expect("captured jsonl");
    let frames: Vec<serde_json::Value> = captured
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid json line"))
        .collect();

    let session_new_calls: Vec<&serde_json::Value> = frames
        .iter()
        .filter(|f| f.get("method").and_then(|m| m.as_str()) == Some("session/new"))
        .collect();
    assert_eq!(session_new_calls.len(), 2);

    let first_params = session_new_calls[0].get("params").expect("params");
    assert_eq!(first_params["cwd"], "/tmp/repo");
    assert_eq!(
        first_params["_meta"]["antigravity"]["systemPrompt"]["append"],
        "Use readonly tools only."
    );
    let mcp_arr = first_params["mcpServers"]
        .as_array()
        .expect("mcpServers array");
    assert_eq!(mcp_arr.len(), 2);
    assert_eq!(
        mcp_arr[0],
        json!({
            "name": "prod_ro",
            "command": "pg-mcp",
            "args": ["--readonly"],
            "env": [{"name": "DB_ENV", "value": "prod"}]
        })
    );
    assert!(mcp_arr[0].get("type").is_none());
    assert_eq!(
        mcp_arr[1],
        json!({
            "type": "http",
            "name": "docs",
            "url": "https://docs.example.com/mcp",
            "headers": [{"name": "X-Api-Key", "value": "k123"}]
        })
    );

    let second_params = session_new_calls[1].get("params").expect("params 2");
    assert_eq!(second_params["mcpServers"], json!([]));
    assert!(second_params.get("_meta").is_none());
}

#[test]
fn deny_tools_globs_override_allow_all_read_allow_tools_and_cached_grants() {
    let mut policy = SecurityPolicy::allow_all();
    policy.allow_tools = vec!["mcp__prod_ro__*".into(), "mcp__prod_rw__query".into()];
    policy.deny_tools = vec![
        "mcp__prod_rw__*".into(),
        "mcp__*__delete_*".into(),
        "Read_File".into(),
    ];

    let mut gate = PolicyGate::new(policy);
    let sid = SessionId::new("sess-1");
    let tid = ThreadId::new("thread-1");

    // Pre-seed AlwaysThread and AlwaysSession grants on denied tools to prove deny_tools wins
    let denied_rw = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("mcp__prod_rw__query");
    let denied_delete = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("mcp__staging__delete_table");
    let denied_read = ToolInvocationRequest::new("read_file", json!({}));

    gate.record_decision(&sid, &tid, &denied_rw, PermissionDecision::AlwaysThread);
    gate.record_decision(&sid, &tid, &denied_delete, PermissionDecision::AlwaysSession);
    gate.record_decision(&sid, &tid, &denied_read, PermissionDecision::AlwaysSession);

    assert_eq!(gate.evaluate(&denied_rw), PolicyDecision::Deny);
    assert_eq!(
        gate.evaluate_scoped(&sid, &tid, &denied_rw),
        PolicyDecision::Deny
    );
    assert_eq!(gate.evaluate(&denied_delete), PolicyDecision::Deny);
    assert_eq!(
        gate.evaluate_scoped(&sid, &tid, &denied_delete),
        PolicyDecision::Deny
    );
    // Overrides allow_read_tools + allow_all + cached AlwaysSession (case-insensitive)
    assert_eq!(gate.evaluate(&denied_read), PolicyDecision::Deny);
    assert_eq!(
        gate.evaluate_scoped(&sid, &tid, &denied_read),
        PolicyDecision::Deny
    );

    // Non-denied tool allowed by allow_all
    let allowed_ro = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("mcp__prod_ro__select");
    assert_eq!(
        gate.evaluate_scoped(&sid, &tid, &allowed_ro),
        PolicyDecision::Allow
    );
}

#[test]
fn allow_tools_matches_both_tool_name_and_claude_tool_name_case_insensitively() {
    let policy = SecurityPolicy::builder()
        .allow_tools(vec![
            "mcp__prod_ro__*".into(),
            "mcp__*__describe".into(),
            "CustomTool".into(),
        ])
        .build();
    let gate = PolicyGate::new(policy);

    let via_claude_name = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("MCP__PROD_RO__Query");
    assert_eq!(gate.evaluate(&via_claude_name), PolicyDecision::Allow);

    let via_middle_glob = ToolInvocationRequest::new("mcp__analytics__describe", json!({}));
    assert_eq!(gate.evaluate(&via_middle_glob), PolicyDecision::Allow);

    let via_exact_ci = ToolInvocationRequest::new("customtool", json!({}));
    assert_eq!(gate.evaluate(&via_exact_ci), PolicyDecision::Allow);

    let unlisted = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("mcp__prod_rw__insert");
    assert_eq!(gate.evaluate(&unlisted), PolicyDecision::PromptUser);
}

#[test]
fn security_policy_patch_tightens_booleans_and_deduplicates_lists() {
    let mut base = SecurityPolicy::default_safe();
    base.allow_all = true;
    base.allow_tools = vec!["mcp__prod_ro__*".into()];
    base.deny_tools = vec!["mcp__danger__*".into()];

    let patch = SecurityPolicyPatch {
        allow_read_tools: None,
        auto_allow_writes_in_worktrees: Some(false),
        allow_all: Some(false),
        allow_tools: vec![
            "MCP__PROD_RO__*".into(),
            "mcp__docs__search".into(),
            "  ".into(),
        ],
        deny_tools: vec!["mcp__DANGER__*".into(), "mcp__prod_rw__*".into()],
        allow_commands: vec!["cargo fmt --check".into()],
        deny_commands: vec!["rm -rf*".into(), "rm -rf*".into()],
        allowed_command_prefixes: vec!["git status".into(), "just test".into()],
    };

    let tightened = base.apply_patch(&patch);
    // `None` kept `true`, `Some(false)` tightened `true` -> `false`
    assert!(tightened.allow_read_tools());
    assert!(!tightened.auto_allow_writes_in_worktrees());
    assert!(!tightened.allow_all);

    assert_eq!(
        tightened.allow_tools(),
        &["mcp__prod_ro__*", "mcp__docs__search"]
    );
    assert_eq!(
        tightened.deny_tools(),
        &["mcp__danger__*", "mcp__prod_rw__*"]
    );
    assert_eq!(tightened.allow_commands(), &["cargo fmt --check"]);
    assert_eq!(tightened.deny_commands(), &["rm -rf*"]);
    assert!(tightened
        .allowed_command_prefixes()
        .contains(&"just test".to_string()));
    assert_eq!(
        tightened
            .allowed_command_prefixes()
            .iter()
            .filter(|c| *c == "git status")
            .count(),
        1
    );
}

#[test]
fn normalized_tool_name_prefers_claude_tool_name_for_scoped_grants() {
    let mut gate = PolicyGate::new(SecurityPolicy::ask_all());
    let sid = SessionId::new("sess-mcp");
    let tid = ThreadId::new("thread-mcp");

    let ro_req = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("mcp__prod_ro__query");
    let rw_req = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("mcp__prod_rw__mutate");

    // Grant AlwaysSession for the read-only MCP tool only
    gate.record_decision(&sid, &tid, &ro_req, PermissionDecision::AlwaysSession);

    // Must allow ro_req, and MUST still prompt for rw_req (no collision on generic `"tool"`!)
    assert_eq!(
        gate.evaluate_scoped(&sid, &tid, &ro_req),
        PolicyDecision::Allow
    );
    assert_eq!(
        gate.evaluate_scoped(&sid, &tid, &rw_req),
        PolicyDecision::PromptUser
    );
}

#[test]
fn toml_parser_parses_allow_tools_and_deny_tools_arrays() {
    let toml = r#"
        [permissions]
        allow_all = true
        allow_tools = [
            "mcp__prod_ro__*",
            "mcp__docs__search",
        ]
        deny_tools = ["mcp__prod_rw__*", "mcp__*__delete_*"]
    "#;

    let policy = SecurityPolicy::from_toml_configs(Some(toml), None).expect("parse toml");
    assert_eq!(
        policy.allow_tools(),
        &["mcp__prod_ro__*", "mcp__docs__search"]
    );
    assert_eq!(
        policy.deny_tools(),
        &["mcp__prod_rw__*", "mcp__*__delete_*"]
    );

    let gate = PolicyGate::new(policy);
    let ro = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("mcp__prod_ro__list");
    let rw = ToolInvocationRequest::new("tool", json!({}))
        .with_claude_tool_name("mcp__prod_rw__drop");
    assert_eq!(gate.evaluate(&ro), PolicyDecision::Allow);
    assert_eq!(gate.evaluate(&rw), PolicyDecision::Deny);
}
