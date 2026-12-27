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
    let opts =
        AcpSessionOptions::default().with_claude_extra_arg("chrome", serde_json::Value::Null);
    assert!(matches!(
        driver
            .load_session_with_options("s1", Path::new("/tmp"), &[], &opts)
            .await,
        Err(AgentDriverError::Unsupported(msg)) if msg.contains("load_session")
    ));
    assert!(matches!(
        driver
            .resume_session_with_options("s1", Path::new("/tmp"), &[], &opts)
            .await,
        Err(AgentDriverError::Unsupported(msg)) if msg.contains("resume_session")
    ));
    assert!(matches!(
        driver
            .fork_session_with_options("s1", Path::new("/tmp"), &[], &opts)
            .await,
        Err(AgentDriverError::Unsupported(msg)) if msg.contains("fork_session")
    ));
}

#[test]
fn formats_stderr_snippet_and_terminated_detail() {
    use super::driver::{format_stderr_snippet, format_terminated_detail};

    assert_eq!(format_stderr_snippet(vec![]), None);
    assert_eq!(format_stderr_snippet(vec!["  ".into(), "".into()]), None);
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
        Err(err) if err.kind() == std::io::ErrorKind::NotFound || err.raw_os_error() == Some(3) => {
            true
        }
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
    let mut dead = false;
    while tokio::time::Instant::now() < deadline {
        if is_pid_dead(pid) {
            dead = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(dead, "child process {pid} leaked after AcpStdioDriver drop");
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_driver_fork_session_roundtrip_and_capability_parse() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir_path =
        std::env::temp_dir().join(format!("grein-acp-fork-{}-{nanos}", std::process::id()));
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
    let driver = StdioAgentDriverFactory::new()
        .spawn(&cfg)
        .await
        .expect("spawn");
    assert!(
        driver
            .initialize()
            .await
            .expect("init")
            .session_capabilities
            .fork
    );

    let mcp = vec![crate::mcp::AcpMcpServer::Http {
        name: "remote".into(),
        url: "https://example.com".into(),
        headers: vec![],
    }];
    let forked = driver
        .fork_session("sess-parent", &dir_path, &mcp)
        .await
        .expect("fork_session");
    assert_eq!(forked.session_id, "sess-fork-1");
    assert_eq!(forked.current_model_id.as_deref(), Some("sonnet"));

    let logged = std::fs::read_to_string(&capture).expect("read capture");
    assert!(
        logged.contains("\"method\":\"session/fork\"")
            && logged.contains("\"sessionId\":\"sess-parent\"")
    );
    assert!(
        !logged.contains("remote"),
        "unsupported MCP must be filtered"
    );

    driver.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&dir_path);
}

#[test]
fn session_options_claude_extra_arg_and_is_empty() {
    let empty = AcpSessionOptions::default();
    assert!(empty.is_empty());

    let with_empty_map = AcpSessionOptions {
        extra_meta: Some(serde_json::Map::new()),
    };
    assert!(with_empty_map.is_empty());

    let opts =
        AcpSessionOptions::default().with_claude_extra_arg("chrome", serde_json::Value::Null);
    assert!(!opts.is_empty());
    assert_eq!(
        serde_json::Value::Object(opts.extra_meta.clone().expect("extra_meta present")),
        serde_json::json!({
            "claudeCode": {
                "options": {
                    "extraArgs": {
                        "chrome": null
                    }
                }
            }
        })
    );

    let mut non_object_meta = serde_json::Map::new();
    non_object_meta.insert("claudeCode".into(), serde_json::Value::Bool(true));
    let repaired = AcpSessionOptions {
        extra_meta: Some(non_object_meta),
    }
    .with_claude_extra_arg("chrome", serde_json::Value::Null)
    .with_claude_extra_arg("verbose", serde_json::Value::Bool(true));
    assert_eq!(
        serde_json::Value::Object(repaired.extra_meta.expect("extra_meta present")),
        serde_json::json!({
            "claudeCode": {
                "options": {
                    "extraArgs": {
                        "chrome": null,
                        "verbose": true
                    }
                }
            }
        })
    );
}

#[test]
fn merge_session_meta_preserves_existing_nested_keys_and_handles_empty() {
    use super::provider_ext::{default_provider_extension, merge_session_meta};

    let mut params = serde_json::json!({ "cwd": "/tmp" });
    merge_session_meta(&mut params, &serde_json::Map::new());
    assert!(params.get("_meta").is_none());

    let claude = AcpSessionOptions::default()
        .with_claude_extra_arg("chrome", serde_json::Value::Null)
        .extra_meta
        .expect("claude meta");
    merge_session_meta(&mut params, &claude);
    default_provider_extension().attach_system_prompt_append(&mut params, "append me");

    let mut extra_claude = serde_json::Map::new();
    extra_claude.insert(
        "claudeCode".into(),
        serde_json::json!({
            "options": {
                "extraArgs": {
                    "debug": true
                }
            }
        }),
    );
    merge_session_meta(&mut params, &extra_claude);

    assert_eq!(
        params.get("_meta"),
        Some(&serde_json::json!({
            "antigravity": {
                "systemPrompt": {
                    "append": "append me"
                }
            },
            "claudeCode": {
                "options": {
                    "extraArgs": {
                        "chrome": null,
                        "debug": true
                    }
                }
            }
        }))
    );

    let mut overwritten = serde_json::json!({ "cwd": "/tmp", "_meta": "not-an-object" });
    merge_session_meta(&mut overwritten, &claude);
    assert_eq!(
        overwritten.pointer("/_meta/claudeCode/options/extraArgs/chrome"),
        Some(&serde_json::Value::Null)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_driver_session_options_emit_claude_meta_merge_antigravity_and_omit_when_empty() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir_path =
        std::env::temp_dir().join(format!("grein-acp-opts-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir_path).expect("create temp test dir");
    let capture = dir_path.join("capture.jsonl");
    let script = dir_path.join("acp_session_options.sh");
    let body = r##"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "__CAPTURE__"
  rest=${line#*\"id\":}
  id=${rest%%,*}
  id=${id%%\}*}
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{},"resume":{}}}}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-new-1"}}\n' "$id" ;;
    *'"method":"session/load"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    *'"method":"session/resume"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    *'"method":"session/fork"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-fork-1"}}\n' "$id" ;;
  esac
done
"##
    .replace("__CAPTURE__", &capture.to_string_lossy());
    std::fs::write(&script, body).expect("write script");

    let cfg = AcpSpawnConfig::new("/bin/sh", [script.to_string_lossy().into_owned()]);
    let driver = StdioAgentDriverFactory::new()
        .spawn(&cfg)
        .await
        .expect("spawn");
    driver.initialize().await.expect("init");

    let chrome_opts =
        AcpSessionOptions::default().with_claude_extra_arg("chrome", serde_json::Value::Null);
    let empty_opts = AcpSessionOptions::default();

    driver
        .new_session_with_options(&dir_path, Some("sys append"), &[], &chrome_opts)
        .await
        .expect("new with options");
    driver
        .load_session_with_options("sess-load", &dir_path, &[], &chrome_opts)
        .await
        .expect("load with options");
    driver
        .resume_session_with_options("sess-resume", &dir_path, &[], &chrome_opts)
        .await
        .expect("resume with options");
    driver
        .fork_session_with_options("sess-fork", &dir_path, &[], &chrome_opts)
        .await
        .expect("fork with options");

    driver
        .new_session_with_options(&dir_path, None, &[], &empty_opts)
        .await
        .expect("new empty options");
    driver
        .load_session_with_options("sess-load-empty", &dir_path, &[], &empty_opts)
        .await
        .expect("load empty options");
    driver
        .resume_session_with_options("sess-resume-empty", &dir_path, &[], &empty_opts)
        .await
        .expect("resume empty options");
    driver
        .fork_session_with_options("sess-fork-empty", &dir_path, &[], &empty_opts)
        .await
        .expect("fork empty options");

    let logged = std::fs::read_to_string(&capture).expect("read capture");
    let requests: Vec<serde_json::Value> = logged
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid json-rpc line"))
        .filter(|v: &serde_json::Value| {
            v.get("method").and_then(|m| m.as_str()) != Some("initialize")
        })
        .collect();
    assert_eq!(requests.len(), 8);

    let expected_chrome = serde_json::json!({
        "options": {
            "extraArgs": {
                "chrome": null
            }
        }
    });

    assert_eq!(requests[0]["method"], "session/new");
    assert_eq!(
        requests[0].pointer("/params/_meta/antigravity/systemPrompt/append"),
        Some(&serde_json::json!("sys append"))
    );
    assert_eq!(
        requests[0].pointer("/params/_meta/claudeCode"),
        Some(&expected_chrome)
    );

    for (idx, method) in [
        (1, "session/load"),
        (2, "session/resume"),
        (3, "session/fork"),
    ] {
        assert_eq!(requests[idx]["method"], method);
        assert_eq!(
            requests[idx].pointer("/params/_meta/claudeCode/options/extraArgs/chrome"),
            Some(&serde_json::Value::Null)
        );
    }

    for (idx, method) in [
        (4, "session/new"),
        (5, "session/load"),
        (6, "session/resume"),
        (7, "session/fork"),
    ] {
        assert_eq!(requests[idx]["method"], method);
        assert!(
            requests[idx]["params"].get("_meta").is_none(),
            "expected _meta omitted for empty {method}, got {}",
            requests[idx]["params"]
        );
    }

    driver.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&dir_path);
}
