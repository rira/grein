use grein_core::port::dto::{PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot};
use grein_workspace::pty_session::{
    PtyMouseEncoding as WsPtyMouseEncoding, PtyMouseMode as WsPtyMouseMode,
    PtyScreenSnapshot as WsPtyScreenSnapshot,
};

#[test]
fn workspace_pty_snapshot_is_identical_to_core_dto() {
    let ws_snap = WsPtyScreenSnapshot {
        rows: 2,
        cols: 3,
        row_wrapped: vec![true, false],
        mouse_protocol_mode: WsPtyMouseMode::AnyMotion,
        mouse_protocol_encoding: WsPtyMouseEncoding::Sgr,
        ..WsPtyScreenSnapshot::default()
    };
    let core_snap: PtyScreenSnapshot = ws_snap;
    assert_eq!(core_snap.row_wrapped, vec![true, false]);
    assert_eq!(core_snap.mouse_protocol_mode, PtyMouseMode::AnyMotion);
    assert_eq!(core_snap.mouse_protocol_encoding, PtyMouseEncoding::Sgr);
}

#[test]
fn discover_default_from_derives_claude_args_per_executable() {
    let temp = tempfile::tempdir().expect("tempdir");
    let early = temp.path().join("early");
    let late = temp.path().join("late");
    std::fs::create_dir_all(&early).unwrap();
    std::fs::create_dir_all(&late).unwrap();

    let make_exec = |dir: &std::path::Path, name: &str| {
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&p, perms).unwrap();
        }
        p
    };

    let _claude = make_exec(&early, "claude");
    let early_only = super::types::AcpBackendConfig::discover_default_from(
        temp.path().to_path_buf(),
        None,
        None,
        None,
        Some(&early.to_string_lossy()),
    );
    assert_eq!(early_only, None);

    let code_acp = make_exec(&late, "claude-code-acp");
    let search = std::env::join_paths([&early, &late])
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let with_code_acp = super::types::AcpBackendConfig::discover_default_from(
        temp.path().to_path_buf(),
        None,
        None,
        None,
        Some(&search),
    )
    .expect("claude-code-acp config");
    assert_eq!(with_code_acp.command, code_acp.to_string_lossy());
    assert!(with_code_acp.args.is_empty());

    let agent_acp = make_exec(&late, "claude-agent-acp");
    let with_agent_acp = super::types::AcpBackendConfig::discover_default_from(
        temp.path().to_path_buf(),
        None,
        None,
        None,
        Some(&search),
    )
    .expect("claude-agent-acp config");
    assert_eq!(with_agent_acp.command, agent_acp.to_string_lossy());
    assert!(with_agent_acp.args.is_empty());
}

#[test]
fn format_driver_failure_appends_and_caps_stderr_without_duplication() {
    use async_trait::async_trait;
    use grein_acp::{
        AcpInitializeResult, AcpSessionInfo, AgentDriver, AgentDriverError, DriverEvent,
    };
    use std::path::Path;
    use tokio::sync::mpsc;

    struct StubDriver {
        stderr: Vec<String>,
        status: Option<String>,
    }

    #[async_trait]
    impl AgentDriver for StubDriver {
        fn is_running(&self) -> bool {
            false
        }
        async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
            unreachable!()
        }
        async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
            unreachable!()
        }
        async fn new_session(
            &self,
            _cwd: &Path,
            _system_prompt_append: Option<&str>,
        ) -> Result<AcpSessionInfo, AgentDriverError> {
            unreachable!()
        }
        async fn send_prompt(
            &self,
            _session_id: &str,
            _prompt: &str,
        ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
            unreachable!()
        }
        async fn respond_permission(
            &self,
            _request_id: serde_json::Value,
            _option_id: Option<&str>,
        ) -> Result<(), AgentDriverError> {
            unreachable!()
        }
        async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
            unreachable!()
        }
        async fn close_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
            unreachable!()
        }
        fn recent_stderr(&self) -> Vec<String> {
            self.stderr.clone()
        }
        fn exit_status(&self) -> Option<String> {
            self.status.clone()
        }
        async fn shutdown(&self) -> Result<(), AgentDriverError> {
            Ok(())
        }
    }

    let dup_driver = StubDriver {
        stderr: vec!["error: unknown option '--acp'".into()],
        status: Some("exit status 1".into()),
    };
    let embedded = AgentDriverError::Terminated(
        "agent process closed its output (exit status 1): error: unknown option '--acp'".into(),
    );
    let deduped =
        super::types::format_driver_failure("ACP initialize failed", &embedded, &dup_driver);
    assert_eq!(deduped.matches("exit status 1").count(), 1, "{deduped}");
    assert_eq!(
        deduped.matches("error: unknown option '--acp'").count(),
        1,
        "{deduped}"
    );

    let long_driver = StubDriver {
        stderr: vec![
            "old-ignored".into(),
            "  ".into(),
            "line-2".into(),
            "line-3".into(),
            "x".repeat(340),
        ],
        status: Some("exit status 2".into()),
    };
    let capped = super::types::format_driver_failure(
        "ACP new_session failed",
        &AgentDriverError::Timeout,
        &long_driver,
    );
    assert!(!capped.contains("old-ignored"), "{capped}");
    assert!(capped.contains("line-2 | line-3 | "), "{capped}");
    assert!(capped.contains("(exit status 2)"), "{capped}");
    assert!(capped.ends_with("..."), "{capped}");
    let stderr_part = capped.split("; stderr: ").nth(1).expect("stderr suffix");
    assert_eq!(stderr_part.chars().count(), 303, "{stderr_part}");
}

#[test]
fn base64_decoder_and_effort_extraction_edge_cases() {
    use grein_core::port::dto::{AgentConfigChoice, AgentConfigOption};

    assert_eq!(
        super::types::decode_base64("SGVsbG8h").unwrap(),
        b"Hello!"
    );
    assert_eq!(
        super::types::decode_base64("data:image/webp;base64, U0dWc\n2JH\tOA ").unwrap(),
        b"SGVsbG8"
    );
    assert_eq!(
        super::types::decode_base64("AQID").unwrap(),
        vec![1, 2, 3]
    );
    assert!(super::types::decode_base64("").is_err());
    assert!(super::types::decode_base64("a").is_err());
    assert!(super::types::decode_base64("ab==c").is_err());

    let opts = vec![
        AgentConfigOption {
            id: "thinking".into(),
            name: "Thinking".into(),
            category: None,
            current_value: "med".into(),
            options: vec![AgentConfigChoice {
                value: "med".into(),
                name: "Medium".into(),
                description: None,
            }],
        },
        AgentConfigOption {
            id: "model".into(),
            name: "Model".into(),
            category: Some("model".into()),
            current_value: "raw-id".into(),
            options: vec![AgentConfigChoice {
                value: "raw-id".into(),
                name: "".into(),
                description: None,
            }],
        },
    ];
    let (model, mode, effort) =
        super::types::extract_model_mode_effort_from_options(&opts, None, None, None);
    assert_eq!(model.as_deref(), Some("raw-id"));
    assert_eq!(mode, None);
    assert_eq!(effort.as_deref(), Some("Medium"));
}
