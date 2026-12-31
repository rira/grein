use std::collections::BTreeMap;

use serde_json::Value;

use super::{
    parse_profile_json, parse_profile_toml, render_mcp_servers_json, render_profile_json,
    render_profile_template_toml, render_profile_toml, try_render_mcp_servers_json, BadgeTone,
    IsolationBackend, McpServerConfig, McpTransport, MountSpec, ProfileConfig, WorkspaceMountMode,
};

const CANONICAL_FULL_PROFILE_TOML: &str = r#"
name = "Prod_RO-01"
description = "Read-only production troubleshooting profile"
badge = "PROD-RO"
badge_tone = "warning"
prompt_on_enter = true
default_agent_provider = "claude"
env_from_host = ["AWS_REGION", "PROD_RO_TOKEN"]
env_remove = ["PROD_RW_TOKEN"]

[isolation]
backend = "podman"
isolate_host_config = true

[isolation.podman]
image = "ghcr.io/grein/agent:v1.2"
workspace_mount = "ro"
network = "none"
encapsulate_shell = true
auth_mounts = [
  { source = "~/.claude", target = "/root/.claude", read_only = true },
]
extra_args = ["--cpus=2", "--memory=2g"]

[policy]
mode = "safe"
allow_read_tools = true
auto_allow_writes_in_worktrees = false
allow_all = false
allow_tools = ["mcp__prod_ro__*"]
deny_tools = ["mcp__prod_rw__*"]
allow_commands = ["kubectl get pods"]
deny_commands = ["kubectl delete *"]
allowed_command_prefixes = ["git status"]

[[mcp_servers]]
name = "prod_ro"
transport = "stdio"
command = "mcp-prod"
args = ["--readonly"]
env_from_host = ["PROD_RO_TOKEN"]

[mcp_servers.env]
LOG_LEVEL = "info"

[[mcp_servers]]
name = "metrics_http"
transport = "http"
url = "https://metrics.internal/mcp"
env_from_host = ["METRICS_KEY"]

[mcp_servers.headers]
X-Tenant = "ops"

[[mcp_servers]]
name = "events_sse"
transport = "sse"
url = "https://events.internal/sse"

[[mcp_servers]]
name = "boxed_db"
transport = "container"
image = "ghcr.io/grein/mcp-db:v1"
network = "none"
read_only_root = true
command = "db-mcp"
args = ["--ro"]
env_from_host = ["DB_URL"]
mounts = [
  { source = "/var/certs", target = "/certs", read_only = true },
]

[mcp_servers.env]
DB_MODE = "readonly"

[env]
APP_ENV = "prod"
"#;

const CANONICAL_PROFILE_JSON: &str = r#"{
  "name": "Staging-API",
  "description": "Staging API access",
  "badge": "STG",
  "badge_tone": "accent",
  "prompt_on_enter": false,
  "default_agent_provider": "agy",
  "isolation": {
    "backend": "host",
    "isolate_host_config": true,
    "podman": null
  },
  "policy": {
    "mode": "ask",
    "allow_read_tools": true,
    "allow_tools": ["mcp__stg__*"],
    "deny_commands": ["rm -rf*"]
  },
  "mcp_servers": [
    {
      "name": "stg_api",
      "transport": "http",
      "url": "https://stg.example.test/mcp",
      "headers": {
        "X-Scope": "read"
      }
    }
  ],
  "env": {
    "TARGET": "staging"
  },
  "env_from_host": ["STG_TOKEN"],
  "env_remove": ["PROD_TOKEN"]
}"#;

mod toml_and_json_roundtrip {
    use super::*;

    #[test]
    fn parses_canonical_full_profile_toml_and_normalizes_name() {
        let cfg = parse_profile_toml(CANONICAL_FULL_PROFILE_TOML).expect("parse full toml");

        assert_eq!(cfg.name, "prod_ro-01");
        assert_eq!(
            cfg.description.as_deref(),
            Some("Read-only production troubleshooting profile")
        );
        assert_eq!(cfg.badge.as_deref(), Some("PROD-RO"));
        assert_eq!(cfg.badge_tone, BadgeTone::Warning);
        assert!(cfg.prompt_on_enter);
        assert_eq!(cfg.default_agent_provider.as_deref(), Some("claude"));
        assert_eq!(cfg.isolation.backend, IsolationBackend::Podman);
        assert!(cfg.isolation.isolate_host_config);

        let podman = cfg.isolation.podman.as_ref().expect("podman config");
        assert_eq!(podman.image, "ghcr.io/grein/agent:v1.2");
        assert_eq!(podman.workspace_mount, WorkspaceMountMode::ReadOnly);
        assert_eq!(podman.network, "none");
        assert!(podman.encapsulate_shell);
        assert_eq!(
            podman.auth_mounts,
            vec![MountSpec {
                source: "~/.claude".into(),
                target: "/root/.claude".into(),
                read_only: true,
            }]
        );
        assert_eq!(podman.extra_args, vec!["--cpus=2", "--memory=2g"]);

        assert_eq!(cfg.policy.mode.as_deref(), Some("safe"));
        assert_eq!(cfg.policy.allow_read_tools, Some(true));
        assert_eq!(cfg.policy.auto_allow_writes_in_worktrees, Some(false));
        assert_eq!(cfg.policy.allow_all, Some(false));
        assert_eq!(cfg.policy.allow_tools, vec!["mcp__prod_ro__*"]);
        assert_eq!(cfg.policy.deny_tools, vec!["mcp__prod_rw__*"]);
        assert_eq!(cfg.policy.allow_commands, vec!["kubectl get pods"]);
        assert_eq!(cfg.policy.deny_commands, vec!["kubectl delete *"]);
        assert_eq!(cfg.policy.allowed_command_prefixes, vec!["git status"]);

        assert_eq!(cfg.mcp_servers.len(), 4);
        assert_eq!(cfg.mcp_servers[0].transport, McpTransport::Stdio);
        assert_eq!(cfg.mcp_servers[1].transport, McpTransport::Http);
        assert_eq!(cfg.mcp_servers[2].transport, McpTransport::Sse);
        assert_eq!(cfg.mcp_servers[3].transport, McpTransport::Container);
        assert_eq!(cfg.env.get("APP_ENV").map(String::as_str), Some("prod"));
        assert_eq!(cfg.env_from_host, vec!["AWS_REGION", "PROD_RO_TOKEN"]);
        assert_eq!(cfg.env_remove, vec!["PROD_RW_TOKEN"]);
    }

    #[test]
    fn applies_schema_defaults_for_minimal_toml_profile() {
        let raw = r#"
name = "minimal"

[isolation]
backend = "podman"

[isolation.podman]
image = "ghcr.io/grein/base:1"

[[mcp_servers]]
name = "local"
command = "local-mcp"
"#;

        let cfg = parse_profile_toml(raw).expect("parse minimal toml");

        assert_eq!(cfg.badge_tone, BadgeTone::Info);
        assert!(!cfg.prompt_on_enter);
        assert!(cfg.isolation.isolate_host_config);
        let podman = cfg.isolation.podman.as_ref().expect("podman");
        assert_eq!(podman.workspace_mount, WorkspaceMountMode::ReadWrite);
        assert_eq!(podman.network, "none");
        assert!(podman.encapsulate_shell);
        assert_eq!(cfg.mcp_servers[0].transport, McpTransport::Stdio);
    }

    #[test]
    fn roundtrips_canonical_profile_through_toml_renderer() {
        let parsed = parse_profile_toml(CANONICAL_FULL_PROFILE_TOML).expect("parse original");

        let rendered = render_profile_toml(&parsed).expect("render toml");
        let reparsed = parse_profile_toml(&rendered).expect("reparse rendered toml");

        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn parses_canonical_profile_json() {
        let parsed = parse_profile_json(CANONICAL_PROFILE_JSON).expect("parse json");

        assert_eq!(parsed.name, "staging-api");
        assert_eq!(parsed.badge_tone, BadgeTone::Accent);
        assert_eq!(parsed.isolation.backend, IsolationBackend::Host);
        assert_eq!(parsed.policy.mode.as_deref(), Some("ask"));
        assert_eq!(parsed.mcp_servers.len(), 1);
        assert_eq!(parsed.mcp_servers[0].transport, McpTransport::Http);
    }

    #[test]
    fn roundtrips_canonical_profile_through_json_renderer() {
        let parsed = parse_profile_json(CANONICAL_PROFILE_JSON).expect("parse json");

        let rendered = render_profile_json(&parsed).expect("render json");
        let reparsed = parse_profile_json(&rendered).expect("reparse json");

        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn ignores_unknown_future_fields_in_toml() {
        let raw = r#"
name = "forward-toml"
future_profile_flag = true

[isolation]
backend = "host"
future_isolation_hint = "ignored"
"#;

        let parsed = parse_profile_toml(raw).expect("unknown TOML fields must be ignored");

        assert_eq!(parsed.name, "forward-toml");
        assert_eq!(parsed.isolation.backend, IsolationBackend::Host);
    }

    #[test]
    fn ignores_unknown_future_fields_in_json() {
        let raw = r#"{
  "name": "forward-json",
  "schema_version": 2,
  "isolation": {
    "backend": "host",
    "future_option": true
  }
}"#;

        let parsed = parse_profile_json(raw).expect("unknown JSON fields must be ignored");

        assert_eq!(parsed.name, "forward-json");
        assert_eq!(parsed.isolation.backend, IsolationBackend::Host);
    }

    #[test]
    fn strips_utf8_bom_when_parsing_toml() {
        let bom_toml = format!("\u{feff}{CANONICAL_FULL_PROFILE_TOML}");

        let from_toml = parse_profile_toml(&bom_toml).expect("parse BOM toml");

        assert_eq!(from_toml.name, "prod_ro-01");
    }

    #[test]
    fn strips_utf8_bom_when_parsing_json() {
        let bom_json = format!("\u{feff}{CANONICAL_PROFILE_JSON}");

        let from_json = parse_profile_json(&bom_json).expect("parse BOM json");

        assert_eq!(from_json.name, "staging-api");
    }
}

mod template_rendering_and_parsing {
    use super::*;

    #[test]
    fn renders_default_template_as_valid_toml_omitting_empty_boilerplate() {
        let default_cfg = ProfileConfig::builtin_default();

        let templ = render_profile_template_toml(&default_cfg).expect("render template");

        assert!(templ.contains("# [isolation.podman]"));
        assert!(templ.contains("# [[mcp_servers]]"));
        assert!(!templ.contains("\nmcp_servers = []"));
        assert!(!templ.contains("\n[policy]\n"));
        assert!(!templ.contains("\n[env]\n"));

        let reparsed = parse_profile_toml(&templ).expect("template must parse as valid TOML");
        assert_eq!(reparsed, default_cfg);
    }

    #[test]
    fn uncommenting_rendered_reference_template_yields_valid_profile() {
        let templ =
            render_profile_template_toml(&ProfileConfig::builtin_default()).expect("render");

        let mut uncommented = String::new();
        for line in templ.lines() {
            if line.starts_with("# ──") || line.trim() == "#" {
                continue;
            }
            let stripped = line.strip_prefix("# ").unwrap_or(line);
            uncommented.push_str(stripped);
            uncommented.push('\n');
        }

        let parsed = parse_profile_toml(&uncommented).expect("uncommented template must parse");
        assert_eq!(parsed.badge.as_deref(), Some("PROD-RO"));
        assert_eq!(parsed.default_agent_provider.as_deref(), Some("claude"));
        assert_eq!(parsed.policy.mode.as_deref(), Some("safe"));
        assert_eq!(parsed.mcp_servers.len(), 2);
        assert_eq!(
            parsed.env.get("DB_MODE").map(String::as_str),
            Some("readonly")
        );
    }

    #[test]
    fn preserves_multiline_description_containing_bracketed_section_like_lines() {
        let raw = r#"
name = "multiline-doc"
description = """
Line one
[policy]
[env]
mcp_servers = []
"""
"#;
        let cfg = parse_profile_toml(raw).expect("parse multiline description");

        let rendered = render_profile_template_toml(&cfg).expect("render template");
        let reparsed = parse_profile_toml(&rendered).expect("reparse multiline template");

        assert_eq!(reparsed.description, cfg.description);
    }
}

mod mcp_json_wire_output {
    use super::*;

    #[test]
    fn renders_exact_mcp_servers_wire_json_for_all_four_transports() {
        let cfg = parse_profile_toml(CANONICAL_FULL_PROFILE_TOML).expect("parse profile");
        let host_env = BTreeMap::from([
            ("PROD_RO_TOKEN".to_string(), "tok-ro".to_string()),
            ("METRICS_KEY".to_string(), "tok-metrics".to_string()),
            ("DB_URL".to_string(), "postgres://ro@db".to_string()),
        ]);

        let raw_json =
            try_render_mcp_servers_json(&cfg.mcp_servers, &host_env).expect("render mcp.json");
        let parsed: Value = serde_json::from_str(&raw_json).expect("valid JSON wire output");
        let servers = parsed["mcpServers"].as_object().expect("mcpServers object");

        assert_eq!(servers.len(), 4);

        let stdio = &servers["prod_ro"];
        assert_eq!(stdio["command"], "mcp-prod");
        assert_eq!(stdio["args"], serde_json::json!(["--readonly"]));
        assert_eq!(stdio["env"]["PROD_RO_TOKEN"], "tok-ro");
        assert_eq!(stdio["env"]["LOG_LEVEL"], "info");

        let http = &servers["metrics_http"];
        assert_eq!(http["type"], "http");
        assert_eq!(http["url"], "https://metrics.internal/mcp");
        assert_eq!(http["headers"]["X-Tenant"], "ops");
        assert_eq!(http["env"]["METRICS_KEY"], "tok-metrics");

        let sse = &servers["events_sse"];
        assert_eq!(sse["type"], "sse");
        assert_eq!(sse["url"], "https://events.internal/sse");
        assert!(sse.get("env").is_none());
        assert!(sse.get("headers").is_none());

        let ctr = &servers["boxed_db"];
        assert_eq!(ctr["command"], "podman");
        assert_eq!(
            ctr["args"],
            serde_json::json!([
                "run",
                "--rm",
                "-i",
                "--cap-drop=ALL",
                "--network",
                "none",
                "--read-only",
                "-v",
                "/var/certs:/certs:ro",
                "-e",
                "DB_MODE",
                "-e",
                "DB_URL",
                "ghcr.io/grein/mcp-db:v1",
                "db-mcp",
                "--ro"
            ])
        );
        assert_eq!(ctr["env"]["DB_URL"], "postgres://ro@db");
        assert_eq!(ctr["env"]["DB_MODE"], "readonly");
    }

    #[test]
    fn explicit_server_env_overrides_env_from_host_in_mcp_json() {
        let raw = r#"
name = "env-override"

[[mcp_servers]]
name = "svc"
transport = "stdio"
command = "svc-bin"
env_from_host = ["SHARED_KEY", "HOST_ONLY"]

[mcp_servers.env]
SHARED_KEY = "from-profile"
"#;
        let cfg = parse_profile_toml(raw).expect("parse profile");
        let host_env = BTreeMap::from([
            ("SHARED_KEY".to_string(), "from-host".to_string()),
            ("HOST_ONLY".to_string(), "kept".to_string()),
        ]);

        let raw_json = render_mcp_servers_json(&cfg.mcp_servers, &host_env);
        let parsed: Value = serde_json::from_str(&raw_json).expect("valid json");

        assert_eq!(
            parsed["mcpServers"]["svc"]["env"]["SHARED_KEY"],
            "from-profile"
        );
        assert_eq!(parsed["mcpServers"]["svc"]["env"]["HOST_ONLY"], "kept");
    }

    #[test]
    fn try_render_mcp_servers_json_rejects_invalid_container_server() {
        let invalid = vec![McpServerConfig {
            name: "bad_ctr".into(),
            transport: McpTransport::Container,
            image: Some("--privileged".into()),
            ..McpServerConfig::default()
        }];

        assert!(try_render_mcp_servers_json(&invalid, &BTreeMap::new()).is_err());
    }

    #[test]
    fn lossy_render_mcp_servers_json_skips_invalid_container_and_keeps_valid_servers() {
        let mixed = vec![
            McpServerConfig {
                name: "bad_ctr".into(),
                transport: McpTransport::Container,
                image: Some("--privileged".into()),
                ..McpServerConfig::default()
            },
            McpServerConfig {
                name: "good_stdio".into(),
                transport: McpTransport::Stdio,
                command: Some("ok-bin".into()),
                ..McpServerConfig::default()
            },
        ];

        let lossy = render_mcp_servers_json(&mixed, &BTreeMap::new());
        let parsed: Value = serde_json::from_str(&lossy).expect("valid lossy json");
        let servers = parsed["mcpServers"].as_object().expect("mcpServers object");
        assert!(!servers.contains_key("bad_ctr"));
        assert_eq!(servers["good_stdio"]["command"], "ok-bin");
    }
}

mod invalid_schema_and_validation_errors {
    use super::*;

    #[test]
    fn rejects_invalid_enum_variants_in_toml_and_json() {
        for bad_toml in [
            "name = \"x\"\nbadge_tone = \"neon\"\n",
            "name = \"x\"\n[isolation]\nbackend = \"docker\"\n",
            "name = \"x\"\n[isolation]\nbackend = \"podman\"\n[isolation.podman]\nimage = \"img:1\"\nworkspace_mount = \"exec\"\n",
            "name = \"x\"\n[[mcp_servers]]\nname = \"s\"\ntransport = \"grpc\"\n",
        ] {
            assert!(
                parse_profile_toml(bad_toml).is_err(),
                "expected invalid enum error for:\n{bad_toml}"
            );
        }

        assert!(parse_profile_json(r#"{"name":"x","badge_tone":"neon"}"#).is_err());
    }

    #[test]
    fn rejects_invalid_profile_names() {
        let overlong = format!("name = \"{}\"\n", "a".repeat(49));
        for bad_toml in [
            "name = \"   \"\n",
            "name = \"bad name\"\n",
            "name = \"bad/name\"\n",
            overlong.as_str(),
        ] {
            assert!(
                parse_profile_toml(bad_toml).is_err(),
                "expected invalid name error for:\n{bad_toml}"
            );
        }
    }

    #[test]
    fn rejects_invalid_policy_mode() {
        let raw = r#"
name = "bad-policy"

[policy]
mode = "yolo"
"#;

        assert!(parse_profile_toml(raw).is_err());
    }

    #[test]
    fn rejects_podman_backend_without_valid_podman_config() {
        for bad_toml in [
            "name = \"p\"\n[isolation]\nbackend = \"podman\"\n",
            "name = \"p\"\n[isolation]\nbackend = \"podman\"\n[isolation.podman]\nimage = \"\"\n",
            "name = \"p\"\n[isolation]\nbackend = \"podman\"\n[isolation.podman]\nimage = \"--bad\"\n",
            "name = \"p\"\n[isolation]\nbackend = \"podman\"\n[isolation.podman]\nimage = \"img:1\"\nnetwork = \"host:bad\"\n",
        ] {
            assert!(
                parse_profile_toml(bad_toml).is_err(),
                "expected podman validation error for:\n{bad_toml}"
            );
        }
    }

    #[test]
    fn rejects_invalid_or_duplicate_mcp_server_definitions() {
        for bad_toml in [
            "name = \"m\"\n[[mcp_servers]]\nname = \"\"\ncommand = \"x\"\n",
            "name = \"m\"\n[[mcp_servers]]\nname = \"dup\"\ncommand = \"a\"\n[[mcp_servers]]\nname = \"dup\"\ncommand = \"b\"\n",
            "name = \"m\"\n[[mcp_servers]]\nname = \"no_cmd\"\ntransport = \"stdio\"\n",
            "name = \"m\"\n[[mcp_servers]]\nname = \"no_url\"\ntransport = \"http\"\n",
            "name = \"m\"\n[[mcp_servers]]\nname = \"no_sse\"\ntransport = \"sse\"\n",
            "name = \"m\"\n[[mcp_servers]]\nname = \"no_img\"\ntransport = \"container\"\n",
        ] {
            assert!(
                parse_profile_toml(bad_toml).is_err(),
                "expected MCP validation error for:\n{bad_toml}"
            );
        }
    }

    #[test]
    fn rejects_invalid_mount_specs_and_env_keys() {
        for bad_toml in [
            "name = \"e\"\n[env]\n\"BAD=KEY\" = \"v\"\n",
            "name = \"e\"\nenv_from_host = [\"\"]\n",
            "name = \"e\"\n[isolation]\nbackend = \"podman\"\n[isolation.podman]\nimage = \"img:1\"\nauth_mounts = [{ source = \"/a:b\", target = \"/dst\" }]\n",
            "name = \"e\"\n[isolation]\nbackend = \"podman\"\n[isolation.podman]\nimage = \"img:1\"\nauth_mounts = [{ source = \"-flag\", target = \"/dst\" }]\n",
        ] {
            assert!(
                parse_profile_toml(bad_toml).is_err(),
                "expected mount/env validation error for:\n{bad_toml}"
            );
        }
    }

    #[test]
    fn rejects_missing_required_name_field() {
        assert!(parse_profile_toml("description = \"missing name\"\n").is_err());
        assert!(parse_profile_json(r#"{"description":"missing name"}"#).is_err());
    }

    #[test]
    fn rejects_wrong_scalar_field_types() {
        assert!(parse_profile_toml("name = \"t\"\nprompt_on_enter = \"yes\"\n").is_err());
        assert!(parse_profile_json(r#"{"name":"t","prompt_on_enter":"yes"}"#).is_err());
    }

    #[test]
    fn rejects_malformed_toml() {
        assert!(parse_profile_toml("[isolation\nbackend = \"host\"\n").is_err());
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(parse_profile_json("{not valid json").is_err());
    }
}
