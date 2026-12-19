use std::path::Path;

use async_trait::async_trait;
use tokio::sync::mpsc;

use super::*;

struct StubAgentDriver;

#[async_trait]
impl AgentDriver for StubAgentDriver {
    fn is_running(&self) -> bool {
        true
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
    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        unreachable!()
    }
}

#[tokio::test]
async fn default_agent_driver_config_setters_return_not_supported() {
    let driver = StubAgentDriver;
    assert!(driver.is_running());
    assert!(matches!(
        driver.set_session_model("s1", "m1").await,
        Err(AgentDriverError::Unsupported(msg)) if msg == "not supported"
    ));
    assert!(matches!(
        driver.set_session_mode("s1", "mode1").await,
        Err(AgentDriverError::Unsupported(msg)) if msg == "not supported"
    ));
    assert!(matches!(
        driver.set_config_option("s1", "cfg", "val").await,
        Err(AgentDriverError::Unsupported(msg)) if msg == "not supported"
    ));
}

#[tokio::test]
async fn default_agent_driver_trait_methods_covered() {
    let driver = StubAgentDriver;
    assert!(driver.recent_stderr().is_empty());
    assert!(driver.exit_status().is_none());
    let mut rx = driver.subscribe_session("s1");
    assert!(rx.try_recv().is_err());
    assert!(matches!(
        driver.submit_prompt("s1", "hi").await,
        Err(AgentDriverError::Unsupported(msg)) if msg.contains("submit_prompt")
    ));
    assert!(matches!(
        driver.fork_session("s1", Path::new("/tmp"), &[]).await,
        Err(AgentDriverError::Unsupported(msg)) if msg.contains("fork_session")
    ));
}

#[test]
fn formats_stderr_snippet_and_terminated_detail() {
    use super::driver::{format_stderr_snippet, format_terminated_detail};

    assert_eq!(format_stderr_snippet(vec![]), None);
    assert_eq!(
        format_stderr_snippet(vec!["  ".into(), "".into()]),
        None
    );
    assert_eq!(
        format_stderr_snippet(vec![
            "ignored-1".into(),
            "line-2".into(),
            "".into(),
            "line-3".into(),
            "  line-4  ".into(),
        ]),
        Some("line-2 | line-3 | line-4".into())
    );

    let long = "a".repeat(350);
    let snippet = format_stderr_snippet(vec![long]).expect("non-empty");
    assert_eq!(snippet.len(), 303);
    assert!(snippet.ends_with("..."));

    assert_eq!(
        format_terminated_detail("agent process closed its output", None, None),
        "agent process closed its output"
    );
    assert_eq!(
        format_terminated_detail(
            "agent process closed its output",
            Some("exit status 1"),
            Some("error: unknown option '--acp'")
        ),
        "agent process closed its output (exit status 1): error: unknown option '--acp'"
    );
}

#[cfg(target_os = "linux")]
fn is_pid_dead(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Ok(stat) => stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
        Err(_) => false,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_pid_dead(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .is_ok_and(|o| !o.status.success())
}

#[tokio::test]
async fn dropping_acp_stdio_driver_without_shutdown_kills_child_and_closes_streams() {
    use std::time::Duration;
    use tokio::time::timeout;

    let runner = StdioProcessRunner::spawn(StdioProcessConfig::new("cat", Vec::<String>::new()))
        .await
        .expect("spawn cat");
    let pid = runner.pid().expect("child pid");
    let driver = AcpStdioDriver::new(runner);

    let mut turn_rx = driver
        .send_prompt("s-drop", "ping")
        .await
        .expect("send_prompt");

    // Drop driver without calling shutdown().
    drop(driver);

    let ev = timeout(Duration::from_secs(2), turn_rx.recv())
        .await
        .expect("turn_rx must not hang after driver drop")
        .expect("terminal error event expected");
    assert!(matches!(ev, DriverEvent::Error { .. }));

    let closed = timeout(Duration::from_secs(2), turn_rx.recv())
        .await
        .expect("turn_rx must close promptly after driver drop");
    assert!(closed.is_none(), "expected closed channel, got {closed:?}");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !is_pid_dead(pid) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        is_pid_dead(pid),
        "child process {pid} leaked after AcpStdioDriver drop"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_driver_fork_session_roundtrip_and_capability_parse() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir_path = std::env::temp_dir().join(format!("grein-acp-fork-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir_path).expect("create temp test dir");
    let capture = dir_path.join("capture.jsonl");
    let script = dir_path.join("acp_fork.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\nprintf '%s\\n' \"$line\" >> \"{}\"\n\
            rest=${{line#*\\\"id\\\":}}; id=${{rest%%,*}}; id=${{id%%\\}}*}}\n\
            case \"$line\" in\n\
            *'\"method\":\"initialize\"'*) printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"protocolVersion\":1,\"agentCapabilities\":{{\"mcpCapabilities\":{{\"http\":false,\"sse\":false}},\"sessionCapabilities\":{{\"fork\":{{}}}}}}}}}}\\n' \"$id\" ;;\n\
            *'\"method\":\"session/fork\"'*) printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"sessionId\":\"sess-fork-1\",\"models\":{{\"currentModelId\":\"sonnet\"}}}}}}\\n' \"$id\" ;;\n\
            esac\ndone\n",
            capture.display()
        ),
    )
    .expect("write script");

    let cfg = AcpSpawnConfig::new("/bin/sh", [script.to_string_lossy().into_owned()]);
    let driver = StdioAgentDriverFactory::new().spawn(&cfg).await.expect("spawn");
    assert!(driver.initialize().await.expect("init").session_capabilities.fork);

    let mcp = vec![crate::mcp::AcpMcpServer::Http {
        name: "remote".into(),
        url: "https://example.com".into(),
        headers: vec![],
    }];
    let forked = driver.fork_session("sess-parent", &dir_path, &mcp).await.expect("fork_session");
    assert_eq!(forked.session_id, "sess-fork-1");
    assert_eq!(forked.current_model_id.as_deref(), Some("sonnet"));

    let logged = std::fs::read_to_string(&capture).expect("read capture");
    assert!(logged.contains("\"method\":\"session/fork\"") && logged.contains("\"sessionId\":\"sess-parent\""));
    assert!(!logged.contains("remote"), "unsupported MCP must be filtered");

    driver.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&dir_path);
}
