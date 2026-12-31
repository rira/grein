use std::path::PathBuf;

use grein_cli::discovery::{resolve_agents_configuration, AcpAgent, AcpAgentKind, DiscoveryError};
use grein_test_util::TempWorkspace;

mod array_and_single_table_variants {
    use super::*;

    #[test]
    fn parses_agents_array_with_command_array_and_string_variants() {
        let ws = TempWorkspace::new().expect("temp workspace");
        let cfg = ws
            .write_file(
                "grein.toml",
                r#"
[[agents]]
name = "claude"
command = ["npx", "-y", "@agentclientprotocol/claude-agent-acp"]

[[agents]]
name = "agy"
command = "/opt/bin/agy"
"#,
            )
            .expect("write grein.toml");

        let resolved = resolve_agents_configuration(Some(&cfg), None).expect("resolve");

        assert_eq!(
            resolved,
            vec![
                AcpAgent {
                    kind: AcpAgentKind::Claude,
                    executable_path: PathBuf::from("npx"),
                    args: vec![
                        "-y".to_string(),
                        "@agentclientprotocol/claude-agent-acp".to_string(),
                    ],
                },
                AcpAgent {
                    kind: AcpAgentKind::Agy,
                    executable_path: PathBuf::from("/opt/bin/agy"),
                    args: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn parses_single_agent_table_alongside_agents_array() {
        let ws = TempWorkspace::new().expect("temp workspace");
        let cfg = ws
            .write_file(
                "grein.toml",
                r#"
[[agents]]
name = "agy"
executable = "/opt/agy"

[agent]
command = ["/opt/custom/acp-server", "--stdio"]
protocol = "acp"
"#,
            )
            .expect("write grein.toml");

        let resolved = resolve_agents_configuration(Some(&cfg), None).expect("resolve");

        assert_eq!(
            resolved,
            vec![
                AcpAgent {
                    kind: AcpAgentKind::Agy,
                    executable_path: PathBuf::from("/opt/agy"),
                    args: Vec::new(),
                },
                AcpAgent {
                    kind: AcpAgentKind::Custom,
                    executable_path: PathBuf::from("/opt/custom/acp-server"),
                    args: vec!["--stdio".to_string()],
                },
            ]
        );
    }

    #[test]
    fn executable_and_path_aliases_override_command_head_while_preserving_args() {
        let ws = TempWorkspace::new().expect("temp workspace");
        let cfg = ws
            .write_file(
                "grein.toml",
                r#"
[[agents]]
kind = "agy"
executable = "/opt/override/agy"
command = ["ignored", "acp", "--stdio"]

[[agents]]
name = "claude"
path = "/opt/override/claude-agent-acp"
"#,
            )
            .expect("write grein.toml");

        let resolved = resolve_agents_configuration(Some(&cfg), None).expect("resolve");

        assert_eq!(
            resolved,
            vec![
                AcpAgent {
                    kind: AcpAgentKind::Agy,
                    executable_path: PathBuf::from("/opt/override/agy"),
                    args: vec!["acp".to_string(), "--stdio".to_string()],
                },
                AcpAgent {
                    kind: AcpAgentKind::Claude,
                    executable_path: PathBuf::from("/opt/override/claude-agent-acp"),
                    args: Vec::new(),
                },
            ]
        );
    }
}

mod kind_aliases_and_fallbacks {
    use super::*;

    #[test]
    fn infers_kind_from_kind_name_and_executable_aliases() {
        let ws = TempWorkspace::new().expect("temp workspace");
        let cfg = ws
            .write_file(
                "grein.toml",
                r#"
[[agents]]
kind = "CLAUDE-AGENT-ACP"
name = "custom-label"
executable = "/usr/local/bin/wrapper"

[[agents]]
name = "claude-code-acp"
executable = "/usr/local/bin/wrapper2"

[[agents]]
executable = "/nix/store/hash-agy/bin/AGY"

[[agents]]
name = "bespoke"
executable = "/opt/bespoke"
"#,
            )
            .expect("write grein.toml");

        let resolved = resolve_agents_configuration(Some(&cfg), None).expect("resolve");
        let kinds: Vec<AcpAgentKind> = resolved.iter().map(|a| a.kind).collect();

        assert_eq!(
            kinds,
            vec![
                AcpAgentKind::Claude,
                AcpAgentKind::Claude,
                AcpAgentKind::Agy,
                AcpAgentKind::Custom,
            ]
        );
    }

    #[test]
    fn skips_entries_with_empty_executable_and_falls_back_to_path_when_all_empty() {
        let ws = TempWorkspace::new().expect("temp workspace");
        let bin_dir = ws.create_dir_all("bin").expect("mkdir bin");
        let discovered_agy = ws
            .write_executable_script("bin/agy", "#!/bin/sh\nexit 0\n")
            .expect("write agy");
        let cfg = ws
            .write_file(
                "grein.toml",
                r#"
[[agents]]
name = "empty-entry"
executable = ""
command = []
"#,
            )
            .expect("write grein.toml");

        let search = bin_dir.to_string_lossy().into_owned();
        let resolved = resolve_agents_configuration(Some(&cfg), Some(&search)).expect("resolve");

        assert_eq!(
            resolved,
            vec![AcpAgent {
                kind: AcpAgentKind::Agy,
                executable_path: discovered_agy,
                args: Vec::new(),
            }]
        );
    }
}

mod invalid_schema_rejections {
    use super::*;

    #[test]
    fn rejects_non_string_element_in_command_array() {
        let ws = TempWorkspace::new().expect("temp workspace");
        let cfg = ws
            .write_file(
                "grein.toml",
                r#"
[[agents]]
name = "claude"
command = ["claude-agent-acp", 42]
"#,
            )
            .expect("write invalid toml");

        let err = resolve_agents_configuration(Some(&cfg), None)
            .expect_err("non-string command item must fail");

        assert!(
            matches!(err, DiscoveryError::IoError(ref msg) if msg.contains("expected string in `command` array")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn rejects_syntax_invalid_toml() {
        let ws = TempWorkspace::new().expect("temp workspace");
        let cfg = ws
            .write_file("grein.toml", "[[agents]\nname = \"unterminated\n")
            .expect("write malformed toml");

        let err =
            resolve_agents_configuration(Some(&cfg), None).expect_err("malformed toml must fail");

        assert!(matches!(err, DiscoveryError::IoError(ref msg) if !msg.is_empty()));
    }
}
