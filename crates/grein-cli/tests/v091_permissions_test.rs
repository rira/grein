use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use grein_acp::{PolicyDecision, SecurityPolicy, ToolInvocationRequest};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode};
use grein_cli::bootstrap::policy::build_runtime_policy;
use grein_cli::bootstrap::{
    build_engine_for_db_with_prefs, build_registry, engine_deps_for_storage,
    open_engine_with_config, BootstrapConfig,
};
use grein_cli::daemon::run_daemon_with_engine;
use grein_cli::engine::{
    dispatch_json_rpc, AcpBackendConfig, AgentTurnPort, EngineClient, GreinEngine, InProcessEngine,
    ThreadUseCasePort, UnixSocketEngineClient,
};
use grein_core::port::dto::{
    ImageAttachment, PermissionDecisionPayload, PermissionDecisionScope, PermissionOption,
};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use grein_core::UserPrefsStore;
use grein_tui::engine_port::{TuiEngineEvent, TuiEnginePort};
use serde_json::{json, Value};
use tokio::time::timeout;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<OsString>)>,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

impl EnvGuard {
    async fn isolate(base: &Path) -> Self {
        let lock = ENV_LOCK.lock().await;
        let xdg_cfg = base.join("xdg-config");
        let xdg_data = base.join("xdg-data");
        let xdg_state = base.join("xdg-state");
        let xdg_cache = base.join("xdg-cache");
        let xdg_runtime = base.join("xdg-runtime");
        let home = base.join("home");
        for dir in [
            &xdg_cfg,
            &xdg_data,
            &xdg_state,
            &xdg_cache,
            &xdg_runtime,
            &home,
        ] {
            std::fs::create_dir_all(dir).expect("mkdir env dir");
        }
        let vars = [
            ("XDG_CONFIG_HOME", xdg_cfg.into_os_string()),
            ("XDG_DATA_HOME", xdg_data.clone().into_os_string()),
            ("XDG_STATE_HOME", xdg_state.clone().into_os_string()),
            ("XDG_CACHE_HOME", xdg_cache.clone().into_os_string()),
            ("XDG_RUNTIME_DIR", xdg_runtime.clone().into_os_string()),
            ("GREIN_DATA_DIR", xdg_data.into_os_string()),
            ("GREIN_STATE_DIR", xdg_state.into_os_string()),
            ("GREIN_CACHE_DIR", xdg_cache.into_os_string()),
            ("GREIN_RUNTIME_DIR", xdg_runtime.into_os_string()),
            ("HOME", home.into_os_string()),
        ];
        let mut saved = Vec::with_capacity(vars.len());
        for (k, v) in vars {
            saved.push((k, std::env::var_os(k)));
            std::env::set_var(k, v);
        }
        Self { saved, _lock: lock }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, prev) in self.saved.drain(..) {
            match prev {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn init_git_repo(dir: &Path, filename: &str) -> PathBuf {
    std::fs::create_dir_all(dir).expect("mkdir repo");
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    run(&["config", "user.name", "Grein Test"]);
    run(&["config", "user.email", "test@grein.dev"]);
    std::fs::write(dir.join(filename), "content\n").expect("write file");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
    std::fs::canonicalize(dir).expect("canon repo")
}

fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::io::Write;
    use std::process::Stdio;

    let path = dir.join(name);
    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 0755 \"$1\"", "sh"])
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn script writer");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(body.as_bytes()).expect("write script");
    }
    let status = child.wait().expect("wait script writer");
    assert!(status.success(), "script writer failed: {status}");
    path
}

fn write_policy_mock_acp(dir: &Path, capture_path: &Path) -> PathBuf {
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys

capture_path = {capture}
sess_seq = 0

def log(obj):
    with open(capture_path, "a", encoding="utf-8") as f:
        f.write(json.dumps(obj) + "\n")

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def req_perm(session_id, perm_id, name, title, args, kind=None, claude_name=None):
    tc = {{"toolCallId": perm_id, "name": name, "title": title, "args": args}}
    if kind:
        tc["kind"] = kind
    if claude_name:
        tc["_meta"] = {{"claudeCode": {{"toolName": claude_name}}}}
    send({{
        "jsonrpc": "2.0",
        "id": perm_id,
        "method": "session/request_permission",
        "params": {{
            "sessionId": session_id,
            "toolCall": tc,
            "options": [
                {{"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"}},
                {{"optionId": "allow_always", "name": "Allow always", "kind": "allow_always"}},
                {{"optionId": "reject_once", "name": "Reject once", "kind": "reject_once"}},
                {{"optionId": "reject_always", "name": "Reject always", "kind": "reject_always"}},
                {{"optionId": "custom_opt", "name": "Custom", "kind": "allow_once"}}
            ]
        }}
    }})
    reply_line = sys.stdin.readline()
    if not reply_line:
        return "eof"
    reply = json.loads(reply_line)
    log({{"type": "perm_reply", "id": perm_id, "reply": reply}})
    return reply.get("result", {{}}).get("outcome", {{}}).get("optionId", "")

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    log(msg)
    method = msg.get("method")
    msg_id = msg.get("id")
    params = msg.get("params") or {{}}

    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": msg_id,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "policy-mock", "version": "1.0"}},
                "authMethods": [],
                "agentCapabilities": {{"promptCapabilities": {{"image": True}}}}
            }}
        }})
    elif method == "session/new":
        sess_seq += 1
        sid = f"sess-{{sess_seq}}"
        send({{"jsonrpc": "2.0", "id": msg_id, "result": {{"sessionId": sid}}}})
    elif method == "session/prompt":
        sid = params.get("sessionId", "sess-1")
        prompt_blocks = params.get("prompt") or []
        text = " ".join(b.get("text", "") for b in prompt_blocks if b.get("type") == "text")
        outcome = "none"
        if "tool:read" in text:
            outcome = req_perm(sid, f"{{sid}}-read", "read_file", "Read Cargo.toml", {{"Path": "Cargo.toml"}}, kind="read", claude_name="Read")
        elif "tool:write" in text:
            outcome = req_perm(sid, f"{{sid}}-write", "write_file", "Write main.rs", {{"Path": "src/main.rs"}}, kind="edit", claude_name="Edit")
        elif "tool:safe_cmd" in text:
            outcome = req_perm(sid, f"{{sid}}-safe", "run_command", "git status", {{"CommandLine": "git status"}}, kind="execute", claude_name="Bash")
        elif "tool:destructive" in text:
            outcome = req_perm(sid, f"{{sid}}-destr-{{msg_id}}", "run_command", "rm -rf /tmp/foo", {{"CommandLine": "rm -rf /tmp/foo"}}, kind="execute", claude_name="Bash")
        elif "tool:claude_mapped" in text:
            outcome = req_perm(sid, f"{{sid}}-cl-{{msg_id}}", "tool", "ls -la", {{"command": "chmod 777 /tmp/bar"}}, kind="execute", claude_name="Bash")
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": sid,
                "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": f"outcome:{{outcome}}"}}}}
            }}
        }})
        send({{"jsonrpc": "2.0", "id": msg_id, "result": {{"stopReason": "end_turn"}}}})
"#,
        capture = serde_json::to_string(&capture_path.to_string_lossy().into_owned()).unwrap()
    );
    let py_path = write_executable_script(dir, "policy_mock_acp.py", &script);
    let wrapper = format!("#!/bin/sh\nexec python3 '{}' \"$@\"\n", py_path.display());
    write_executable_script(dir, "policy_mock_acp.sh", &wrapper)
}

#[tokio::test]
async fn part_a_policy_builder_modes_toml_overlay_and_malformed_resilience() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::isolate(temp.path()).await;
    let cwd = temp.path().join("repo");
    std::fs::create_dir_all(cwd.join(".grein")).expect("mkdir .grein");

    let safe = build_runtime_policy("safe", &cwd);
    assert_eq!(safe, SecurityPolicy::default_safe());

    let unknown = build_runtime_policy("something-invalid", &cwd);
    assert_eq!(unknown, SecurityPolicy::default_safe());

    let ask = build_runtime_policy("ASK", &cwd);
    assert_eq!(ask, SecurityPolicy::ask_all());

    let auto = build_runtime_policy(" auto ", &cwd);
    assert_eq!(auto, SecurityPolicy::allow_all());

    // Global XDG policy.toml + local .grein/policy.toml overlay
    let global_dir = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("grein");
    std::fs::create_dir_all(&global_dir).expect("mkdir global grein");
    std::fs::write(
        global_dir.join("policy.toml"),
        "allow_commands = [\"make test\"]\n",
    )
    .expect("write global policy.toml");
    std::fs::write(
        cwd.join(".grein/policy.toml"),
        "deny_commands = [\"curl *\"]\n",
    )
    .expect("write local policy.toml");

    let overlaid = build_runtime_policy("safe", &cwd);
    let make_req = ToolInvocationRequest::new("run_command", json!({"CommandLine": "make test"}));
    let curl_req = ToolInvocationRequest::new(
        "run_command",
        json!({"CommandLine": "curl https://example.com"}),
    );
    assert_eq!(
        grein_acp::PolicyGate::new(overlaid.clone()).evaluate(&make_req),
        PolicyDecision::Allow
    );
    assert_eq!(
        grein_acp::PolicyGate::new(overlaid).evaluate(&curl_req),
        PolicyDecision::Deny
    );

    // Malformed local policy.toml does not panic and preserves global overlay + base mode
    std::fs::write(
        cwd.join(".grein/policy.toml"),
        "allow_read_tools = not_a_bool\n",
    )
    .expect("write malformed policy.toml");
    let resilient = build_runtime_policy("safe", &cwd);
    assert_eq!(
        grein_acp::PolicyGate::new(resilient).evaluate(&make_req),
        PolicyDecision::Allow
    );
}

#[tokio::test]
async fn part_a_bootstrap_wires_live_policy_gate_and_hot_reloads_via_engine_and_prefs() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::isolate(temp.path()).await;
    let repo = init_git_repo(&temp.path().join("repo"), "README.md");
    let capture = temp.path().join("policy_capture.jsonl");
    let mock_bin = write_policy_mock_acp(temp.path(), &capture);

    let db_path = temp.path().join("session.db");
    let prefs_path = temp.path().join("prefs.db");
    let prefs = Arc::new(UserPrefsStore::open(&prefs_path).expect("open prefs"));
    // Default tool_approval_policy is "safe".
    let cfg = BootstrapConfig {
        cwd: repo.clone(),
        search_path: None,
        acp_config_path: None,
        agent_bin_env: Some(mock_bin.to_string_lossy().into_owned()),
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: Some(prefs_path),
        state_dir: temp.path().join("state"),
        default_db_path: db_path.clone(),
        default_socket_path: temp.path().join("daemon.sock"),
        initial_mode: InitialSessionMode::Agent,
        sandbox: false,
        profile_name: None,
        worktrees_base_dir: None,
        shadow_base_dir: None,
    };
    let registry = build_registry(&cfg).expect("registry");
    registry.start_all().await.expect("start_all");

    let engine = Arc::new(
        build_engine_for_db_with_prefs(&db_path, &cfg, &registry, Arc::clone(&prefs) as _)
            .expect("build engine"),
    );

    // Serve engine over Unix socket daemon to test BOTH in-process and daemon live reload.
    let sock_path = temp.path().join("policy_daemon.sock");
    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&engine) as Arc<dyn GreinEngine>;
    let sock_clone = sock_path.clone();
    let daemon_handle = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, dyn_engine).await;
    });
    for _ in 0..100 {
        if sock_path.exists() && tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let socket_client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");
    let port = Arc::new(
        EngineClientPort::new_with_mode_and_prefs(
            socket_client,
            InitialSessionMode::Agent,
            Arc::clone(&prefs) as _,
        )
        .with_initial_cwd(Some(repo.to_string_lossy().into_owned())),
    );
    let mut events_rx = port.subscribe_events().await.expect("subscribe");
    let session = port.hydrate_session().await.expect("hydrate");
    let root_id = session.active_thread_id.clone();

    // 1. Under "safe": read_file and `git status` auto-allow without PermissionRequested.
    port.send_turn(&root_id, "tool:read").await.expect("read");
    port.send_turn(&root_id, "tool:safe_cmd")
        .await
        .expect("safe_cmd");

    // 2. Under "safe": write_file in main repo (non-worktree) MUST prompt with full options & claude_tool_name.
    let port_bg = Arc::clone(&port);
    let root_bg = root_id.clone();
    let write_task = tokio::spawn(async move { port_bg.send_turn(&root_bg, "tool:write").await });

    let (req_id, tool_name, options) = timeout(Duration::from_secs(5), async {
        while let Some(ev) = events_rx.recv().await {
            if let TuiEngineEvent::PermissionRequested {
                request_id,
                tool_name,
                options,
                ..
            } = ev
            {
                return (request_id, tool_name, options);
            }
        }
        panic!("stream closed before PermissionRequested");
    })
    .await
    .expect("timeout waiting for write PermissionRequested");
    assert_eq!(tool_name.as_deref(), Some("Edit"));
    assert!(options.iter().any(|o| o.option_id == "allow_once"));
    assert!(options.iter().any(|o| o.option_id == "allow_always"));
    port.resolve_permission(&req_id, true)
        .await
        .expect("approve write");
    write_task.await.expect("join").expect("write turn");

    // 3. Under "safe": write_file inside an isolated git worktree auto-allows!
    let wt_thread = port
        .fork_branch(&root_id, Some("wt-branch"))
        .await
        .expect("fork");
    let wt_cwd = port
        .ensure_thread_worktree(&wt_thread.id)
        .await
        .expect("ensure worktree");
    assert!(Path::new(&wt_cwd).join(".git").is_file());
    port.send_turn(&wt_thread.id, "tool:write")
        .await
        .expect("worktree write auto-allowed");

    // 4. Live reload safe -> ask via save_ui_preference over daemon socket: read_file now prompts!
    port.save_ui_preference("tool_approval_policy", "ask")
        .await
        .expect("reload to ask");
    let port_bg2 = Arc::clone(&port);
    let root_bg2 = root_id.clone();
    let ask_read_task =
        tokio::spawn(async move { port_bg2.send_turn(&root_bg2, "tool:read").await });
    let ask_req_id = timeout(Duration::from_secs(5), async {
        while let Some(ev) = events_rx.recv().await {
            if let TuiEngineEvent::PermissionRequested { request_id, .. } = ev {
                return request_id;
            }
        }
        panic!("stream closed before ask PermissionRequested");
    })
    .await
    .expect("timeout waiting for ask read PermissionRequested");
    port.resolve_permission(&ask_req_id, true)
        .await
        .expect("approve ask read");
    ask_read_task.await.expect("join").expect("ask read turn");

    // 5. Live reload ask -> auto via save_ui_preference: destructive command now auto-allows!
    port.save_ui_preference("tool_approval_policy", "auto")
        .await
        .expect("reload to auto");
    port.send_turn(&root_id, "tool:destructive")
        .await
        .expect("destructive auto-allowed under auto mode");

    // 6. Also verify direct InProcessEngine::set_tool_approval_policy reloads back to "ask".
    engine.set_tool_approval_policy("ask");
    let port_bg3 = Arc::clone(&port);
    let root_bg3 = root_id.clone();
    let ask_again_task =
        tokio::spawn(async move { port_bg3.send_turn(&root_bg3, "tool:safe_cmd").await });
    let ask_again_id = timeout(Duration::from_secs(5), async {
        while let Some(ev) = events_rx.recv().await {
            if let TuiEngineEvent::PermissionRequested { request_id, .. } = ev {
                return request_id;
            }
        }
        panic!("stream closed before ask_again PermissionRequested");
    })
    .await
    .expect("timeout waiting for ask_again PermissionRequested");
    port.resolve_permission(&ask_again_id, true)
        .await
        .expect("approve ask_again");
    ask_again_task.await.expect("join").expect("ask_again turn");

    daemon_handle.abort();
    engine.shutdown().await;
    registry.shutdown_all().await.expect("shutdown_all");
}

#[tokio::test]
async fn part_a_permission_options_scoped_recording_no_double_grant_and_rpc_roundtrip() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::isolate(temp.path()).await;
    let repo = init_git_repo(&temp.path().join("repo"), "README.md");
    let capture = temp.path().join("perm_opts_capture.jsonl");
    let mock_bin = write_policy_mock_acp(temp.path(), &capture);

    let db_path = temp.path().join("perm_opts.db");
    let prefs_path = temp.path().join("prefs.db");
    let prefs = Arc::new(UserPrefsStore::open(&prefs_path).expect("open prefs"));
    let cfg = BootstrapConfig {
        cwd: repo.clone(),
        search_path: None,
        acp_config_path: None,
        agent_bin_env: Some(mock_bin.to_string_lossy().into_owned()),
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: Some(prefs_path),
        state_dir: temp.path().join("state"),
        default_db_path: db_path.clone(),
        default_socket_path: temp.path().join("daemon.sock"),
        initial_mode: InitialSessionMode::Agent,
        sandbox: false,
        profile_name: None,
        worktrees_base_dir: None,
        shadow_base_dir: None,
    };
    let registry = build_registry(&cfg).expect("registry");
    registry.start_all().await.expect("start_all");

    let engine = Arc::new(
        build_engine_for_db_with_prefs(&db_path, &cfg, &registry, Arc::clone(&prefs) as _)
            .expect("build engine"),
    );
    let port = EngineClientPort::new_with_mode_and_prefs(
        EngineClient::in_process(Arc::clone(&engine)),
        InitialSessionMode::Agent,
        Arc::clone(&prefs) as _,
    );
    let mut events_rx = port.subscribe_events().await.expect("subscribe");
    let main = engine.ensure_main_thread().await.expect("main");

    // Helper to wait for PermissionRequested and assert fields.
    async fn next_perm(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<TuiEngineEvent>,
    ) -> (
        String,
        Option<String>,
        Option<String>,
        Vec<PermissionOption>,
    ) {
        timeout(Duration::from_secs(5), async {
            while let Some(ev) = rx.recv().await {
                if let TuiEngineEvent::PermissionRequested {
                    request_id,
                    thread_id,
                    tool_name,
                    options,
                    ..
                } = ev
                {
                    return (request_id, thread_id, tool_name, options);
                }
            }
            panic!("stream closed before PermissionRequested");
        })
        .await
        .expect("timeout waiting for PermissionRequested")
    }

    // 1. AllowOnce MUST NOT double-grant: calling destructive command a second time MUST still prompt!
    let eng1 = Arc::clone(&engine);
    let tid1 = main.thread_id.clone();
    let t1 =
        tokio::spawn(async move { eng1.send_turn_for_thread(&tid1, "tool:destructive").await });
    let (req1, p_tid1, p_tool1, p_opts1) = next_perm(&mut events_rx).await;
    assert_eq!(p_tid1.as_deref(), Some(main.thread_id.as_str()));
    assert_eq!(p_tool1.as_deref(), Some("Bash"));
    assert_eq!(p_opts1.len(), 5);
    port.resolve_permission_payload(PermissionDecisionPayload::with_option(
        req1,
        true,
        None,
        Some(PermissionDecisionScope::Once),
    ))
    .await
    .expect("resolve allow once");
    t1.await.expect("join").expect("t1 ok");

    // Second invocation of the SAME destructive command MUST prompt again (no double-grant!).
    let eng2 = Arc::clone(&engine);
    let tid2 = main.thread_id.clone();
    let t2 =
        tokio::spawn(async move { eng2.send_turn_for_thread(&tid2, "tool:destructive").await });
    let (req2, _, _, _) = next_perm(&mut events_rx).await;
    // Also test explicit `option_id` ("custom_opt") and JSON-RPC roundtrip with option_id + scope!
    let rpc_resp = dispatch_json_rpc(
        engine.as_ref(),
        &json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "permissions.resolve",
            "params": {
                "request_id": req2,
                "allow": true,
                "option_id": "custom_opt",
                "scope": "once"
            }
        })
        .to_string(),
    )
    .await;
    let rpc_val: Value = serde_json::from_str(&rpc_resp).expect("rpc json");
    assert_eq!(rpc_val["result"]["allow"], true);
    t2.await.expect("join").expect("t2 ok");

    // 2. Thread-scoped Allow (`AlwaysThread`) via `Always`/`Thread` scope selects `allow_always`
    // and auto-allows subsequent calls in the same thread without prompting!
    let eng3 = Arc::clone(&engine);
    let tid3 = main.thread_id.clone();
    let t3 =
        tokio::spawn(async move { eng3.send_turn_for_thread(&tid3, "tool:destructive").await });
    let (req3, _, _, _) = next_perm(&mut events_rx).await;
    // Test legacy `decision`-only RPC param backward compatibility paired with scope: "thread"
    let rpc_legacy = dispatch_json_rpc(
        engine.as_ref(),
        &json!({
            "jsonrpc": "2.0",
            "id": 100,
            "method": "permissions.resolve",
            "params": {
                "request_id": req3,
                "decision": true,
                "scope": "thread"
            }
        })
        .to_string(),
    )
    .await;
    let rpc_legacy_val: Value = serde_json::from_str(&rpc_legacy).expect("legacy rpc json");
    assert_eq!(rpc_legacy_val["result"]["allow"], true);
    t3.await.expect("join").expect("t3 ok");

    // Subsequent call in same thread is auto-allowed (no PermissionRequested)!
    engine
        .send_turn_for_thread(&main.thread_id, "tool:destructive")
        .await
        .expect("t4 auto-allowed by AlwaysThread");

    // 3. Scoped Deny (`PermissionDecisionScope::Deny`) selects `reject_always` and auto-denies subsequent calls!
    let eng5 = Arc::clone(&engine);
    let tid5 = main.thread_id.clone();
    let t5 =
        tokio::spawn(async move { eng5.send_turn_for_thread(&tid5, "tool:claude_mapped").await });
    let (req5, _, p_tool5, _) = next_perm(&mut events_rx).await;
    assert_eq!(p_tool5.as_deref(), Some("Bash"));
    port.resolve_permission_payload(PermissionDecisionPayload::with_option(
        req5,
        false,
        None,
        Some(PermissionDecisionScope::Deny),
    ))
    .await
    .expect("resolve scoped deny");
    t5.await.expect("join").expect("t5 ok");

    // Subsequent call to `tool:claude_mapped` auto-denies with `reject_once` / `reject*` without prompting!
    engine
        .send_turn_for_thread(&main.thread_id, "tool:claude_mapped")
        .await
        .expect("t6 auto-denied");

    // Verify captured optionIds sent to ACP!
    let captured: Vec<Value> = std::fs::read_to_string(&capture)
        .expect("read capture")
        .lines()
        .map(|l| serde_json::from_str(l).expect("json line"))
        .collect();
    let perm_replies: Vec<String> = captured
        .iter()
        .filter(|v| v.get("type").and_then(Value::as_str) == Some("perm_reply"))
        .map(|v| {
            v["reply"]["result"]["outcome"]["optionId"]
                .as_str()
                .unwrap_or("")
                .to_string()
        })
        .collect();
    assert_eq!(
        perm_replies,
        vec![
            "allow_once",    // t1: AllowOnce
            "custom_opt",    // t2: explicit option_id
            "allow_always",  // t3: scope=thread -> allow_always
            "allow_once",    // t4: auto-allowed by AlwaysThread
            "reject_always", // t5: scope=deny -> reject_always
            "reject_once",   // t6: auto-denied by PolicyGate::Deny
        ]
    );

    engine.shutdown().await;
    registry.shutdown_all().await.expect("shutdown_all");
}

#[tokio::test]
async fn part_a_bmp_and_tiff_attachments_fallback_to_disk_even_when_image_prompts_supported() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::isolate(temp.path()).await;
    let capture = temp.path().join("bmp_capture.jsonl");
    let mock_bin = write_policy_mock_acp(temp.path(), &capture);

    let db_path = temp.path().join("bmp.db");
    let state_dir = temp.path().join("state");
    let cfg = AcpBackendConfig {
        command: mock_bin.to_string_lossy().into_owned(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let engine = open_engine_with_config(&db_path, temp.path().to_path_buf(), Some(cfg))
        .expect("open engine");
    engine.set_state_dir(state_dir.clone());
    let main = engine.ensure_main_thread().await.expect("main");

    // 1x1 BMP payload (base64)
    let bmp_b64 = "Qk0eAAAAAAAAABoAAAAMAAAAAQABAAEAGAAAAAAAAAD/AAAA";
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    // Turn 1: BMP only -> even though supports_image_prompts == true, BMP goes to disk!
    engine
        .send_turn_with_attachments(
            &main.thread_id,
            "inspect bmp",
            &[ImageAttachment {
                mime_type: "image/bmp".to_string(),
                data_base64: bmp_b64.to_string(),
                label: None,
            }],
        )
        .await
        .expect("send bmp turn");

    // Turn 2: PNG + TIFF -> PNG sent inline, TIFF saved to disk!
    engine
        .send_turn_with_attachments(
            &main.thread_id,
            "inspect mixed",
            &[
                ImageAttachment {
                    mime_type: "image/png".to_string(),
                    data_base64: png_b64.to_string(),
                    label: None,
                },
                ImageAttachment {
                    mime_type: "image/tiff".to_string(),
                    data_base64: bmp_b64.to_string(),
                    label: None,
                },
            ],
        )
        .await
        .expect("send mixed turn");

    let prompts: Vec<Value> = std::fs::read_to_string(&capture)
        .expect("read capture")
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("json"))
        .filter(|v| v.get("method").and_then(Value::as_str) == Some("session/prompt"))
        .collect();
    assert_eq!(prompts.len(), 2);

    // Prompt 1: BMP only -> text block with [Attached image: ...bmp], zero image blocks!
    let p1_blocks = prompts[0]["params"]["prompt"].as_array().expect("p1 array");
    assert!(
        !p1_blocks
            .iter()
            .any(|b| b.get("type").and_then(Value::as_str) == Some("image")),
        "BMP must not be sent as inline ACP image block: {p1_blocks:?}"
    );
    let p1_text = p1_blocks[0]["text"].as_str().expect("p1 text");
    assert!(p1_text.contains("[Attached image: "));
    assert!(p1_text.contains(".bmp]"));
    assert!(p1_text.contains("inspect bmp"));

    // Prompt 2: PNG inline + TIFF on disk!
    let p2_blocks = prompts[1]["params"]["prompt"].as_array().expect("p2 array");
    let p2_images: Vec<&Value> = p2_blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("image"))
        .collect();
    assert_eq!(p2_images.len(), 1);
    assert_eq!(p2_images[0]["mimeType"].as_str(), Some("image/png"));
    let p2_text = p2_blocks
        .iter()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .and_then(|b| b.get("text"))
        .and_then(Value::as_str)
        .expect("p2 text");
    assert!(p2_text.contains(".tiff]"));
    assert!(p2_text.contains("inspect mixed"));

    // Verify attachments exist on disk under state_dir/attachments.
    let saved_files: Vec<_> = std::fs::read_dir(state_dir.join("attachments"))
        .expect("read attachments dir")
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(saved_files.len(), 2);

    engine.shutdown().await;
}

#[tokio::test]
async fn part_b_multi_root_daemon_client_initial_cwd_and_workspace_root_routing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _env = EnvGuard::isolate(temp.path()).await;

    let repo_a = init_git_repo(&temp.path().join("repo_a"), "repo_a_only.txt");
    let repo_b = init_git_repo(&temp.path().join("repo_b"), "repo_b_only.txt");
    let repo_b_sub = repo_b.join("subdir");
    std::fs::create_dir_all(&repo_b_sub).expect("mkdir repo_b/subdir");
    let canon_b_sub = std::fs::canonicalize(&repo_b_sub).expect("canon subdir");

    let capture = temp.path().join("multi_root_capture.jsonl");
    let mock_bin = write_policy_mock_acp(temp.path(), &capture);

    let db_path = temp.path().join("global.db");
    let prefs_path = temp.path().join("prefs.db");
    let prefs = Arc::new(UserPrefsStore::open(&prefs_path).expect("open prefs"));

    // Start daemon in repo_a!
    let daemon_cfg = BootstrapConfig {
        cwd: repo_a.clone(),
        search_path: None,
        acp_config_path: None,
        agent_bin_env: Some(mock_bin.to_string_lossy().into_owned()),
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: Some(prefs_path),
        state_dir: temp.path().join("state"),
        default_db_path: db_path.clone(),
        default_socket_path: temp.path().join("daemon.sock"),
        initial_mode: InitialSessionMode::Agent,
        sandbox: false,
        profile_name: None,
        worktrees_base_dir: None,
        shadow_base_dir: None,
    };
    let registry = build_registry(&daemon_cfg).expect("registry");
    registry.start_all().await.expect("start_all");

    let engine = Arc::new(
        build_engine_for_db_with_prefs(&db_path, &daemon_cfg, &registry, Arc::clone(&prefs) as _)
            .expect("build engine"),
    );

    let sock_path = temp.path().join("multi_root.sock");
    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&engine) as Arc<dyn GreinEngine>;
    let sock_clone = sock_path.clone();
    let daemon_handle = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, dyn_engine).await;
    });
    for _ in 0..100 {
        if sock_path.exists() && tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Client connects from repo_b!
    let repo_b_str = repo_b.to_string_lossy().into_owned();
    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");
    let port = EngineClientPort::new_with_mode_and_prefs(
        client,
        InitialSessionMode::Agent,
        Arc::clone(&prefs) as _,
    )
    .with_initial_cwd(Some(repo_b_str.clone()));

    // 1. Empty-DB hydrate_session in Agent mode focuses/creates root in repo_b, NOT repo_a!
    let hydrated = port.hydrate_session().await.expect("hydrate");
    let meta1 = port.thread_metadata().await.expect("meta1");
    let active_meta = meta1
        .iter()
        .find(|m| m.thread_id == hydrated.active_thread_id)
        .expect("active meta");
    assert_eq!(active_meta.cwd.as_deref(), Some(repo_b_str.as_str()));
    assert_eq!(
        active_meta.workspace_root.as_deref(),
        Some(repo_b_str.as_str())
    );

    // 2. create_root creates root in repo_b and passes repo_b to ACP session/new.
    let root_b = port.create_root(Some("Root B")).await.expect("create_root");
    port.send_turn(&root_b.id, "hello root b")
        .await
        .expect("turn root b");

    // 3. create_root_in_cwd with relative "subdir" resolves against initial_cwd (repo_b/subdir).
    let sub_b = port
        .create_root_in_cwd(Some("Sub B"), Some("subdir"))
        .await
        .expect("create_root_in_cwd relative");
    port.send_turn(&sub_b.id, "hello sub b")
        .await
        .expect("turn sub b");

    // 4. create_agent_thread with cwd=None, parent=None inherits initial_cwd (repo_b).
    let agent_b = port
        .create_agent_thread(Some("Agent B"), None, None, None)
        .await
        .expect("create_agent_thread");
    port.send_turn(&agent_b.id, "hello agent b")
        .await
        .expect("turn agent b");

    // 5. create_terminal with parent=None, cwd=None inherits initial_cwd (repo_b).
    let term_b = port
        .create_terminal(None, Some("Term B"), None, 24, 80)
        .await
        .expect("create_terminal");

    // 6. create_group with parent=None gets workspace_root=repo_b; child agent inherits repo_b!
    let grp_b = port
        .create_group(Some("Group B"), None)
        .await
        .expect("create_group");
    let child_in_grp = port
        .create_agent_thread(Some("Child B"), None, Some(&grp_b.id), None)
        .await
        .expect("create child under group");
    port.send_turn(&child_in_grp.id, "hello group child")
        .await
        .expect("turn group child");

    // 7. list_workspace_files(None) uses initial_cwd (repo_b), NOT daemon's repo_a!
    let files = port.list_workspace_files(None).await.expect("list files");
    assert!(
        files.iter().any(|f| f == "repo_b_only.txt"),
        "expected repo_b_only.txt in {files:?}"
    );
    assert!(
        !files.iter().any(|f| f == "repo_a_only.txt"),
        "unexpected repo_a_only.txt in {files:?}"
    );

    // Check persisted cwd & workspace_root on all created threads!
    let meta = port.thread_metadata().await.expect("all meta");
    let find_meta = |id: &str| meta.iter().find(|m| m.thread_id == id).unwrap();

    for id in [&root_b.id, &agent_b.id, &term_b.id, &child_in_grp.id] {
        let m = find_meta(id);
        assert_eq!(m.cwd.as_deref(), Some(repo_b_str.as_str()), "cwd for {id}");
        assert_eq!(
            m.workspace_root.as_deref(),
            Some(repo_b_str.as_str()),
            "workspace_root for {id}"
        );
    }
    let sub_meta = find_meta(&sub_b.id);
    assert_eq!(
        sub_meta.cwd.as_deref(),
        Some(canon_b_sub.to_string_lossy().as_ref())
    );
    assert_eq!(
        sub_meta.workspace_root.as_deref(),
        Some(repo_b_str.as_str())
    );
    let grp_meta = find_meta(&grp_b.id);
    assert_eq!(
        grp_meta.workspace_root.as_deref(),
        Some(repo_b_str.as_str())
    );

    // 8. Verify ACP session/new received repo_b (and repo_b/subdir), never repo_a!
    let new_sessions: Vec<PathBuf> = std::fs::read_to_string(&capture)
        .expect("read capture")
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("json"))
        .filter(|v| v.get("method").and_then(Value::as_str) == Some("session/new"))
        .map(|v| PathBuf::from(v["params"]["cwd"].as_str().expect("cwd")))
        .collect();
    assert_eq!(new_sessions.len(), 4);
    assert_eq!(new_sessions[0], repo_b);
    assert_eq!(new_sessions[1], canon_b_sub);
    assert_eq!(new_sessions[2], repo_b);
    assert_eq!(new_sessions[3], repo_b);

    daemon_handle.abort();
    engine.shutdown().await;
    registry.shutdown_all().await.expect("shutdown_all");

    // 9. Verify engine-level workspace_root fallback in acp.rs (`t.cwd = None` -> `t.workspace_root`)
    // and thread_ops.rs (`/:cd` relative path respects `workspace_root` when `t.cwd` is None).
    let storage = Arc::new(SqliteStorage::in_memory().expect("in-memory sqlite"));
    let mut deps = engine_deps_for_storage(
        Arc::clone(&storage) as Arc<dyn SessionRepository>,
        repo_a.clone(),
        Some(AcpBackendConfig {
            command: mock_bin.to_string_lossy().into_owned(),
            args: Vec::new(),
            auth_method: None,
            cwd: repo_a.clone(),
        }),
    );
    let _ = &mut deps;
    let fallback_engine = InProcessEngine::with_dependencies(deps).expect("fallback engine");
    let grp = fallback_engine
        .create_group_in_cwd(Some("WS Root Group"), None, Some(repo_b_str.as_str()))
        .await
        .expect("group in repo_b");
    let grp_tid: grein_core::model::ThreadId =
        serde_json::from_value(Value::String(grp.thread_id.clone())).unwrap();
    // Create a thread directly with cwd=None and workspace_root=Some(repo_b) to exercise acp.rs & thread_ops.rs fallback.
    let root_node =
        grein_core::model::ConversationNode::new_root(grein_core::model::AuthorRole::System, "");
    storage.insert_node(&root_node).expect("insert node");
    let ws_only_thread = grein_core::model::Thread::new(
        grein_core::model::ThreadId::new_v7(),
        root_node.id,
        grein_core::model::AnchorId::new(),
        root_node.id,
        grein_core::model::ThreadStatus::Idle,
    )
    .with_title("WS Only")
    .with_workspace_root(repo_b_str.clone());
    storage
        .insert_anchor(
            &ws_only_thread.anchor_id.0,
            &grein_core::model::Anchor {
                level: 1,
                title: "WS Only".into(),
                slug: "ws-only".into(),
                line_number: 1,
            },
        )
        .expect("insert anchor");
    storage
        .insert_thread(&ws_only_thread)
        .expect("insert thread");
    let ws_tid_str = ws_only_thread.id.0.to_string();

    // acp.rs fallback: session/new must use workspace_root (repo_b), NOT engine cwd (repo_a)!
    let before_count = std::fs::read_to_string(&capture).unwrap().lines().count();
    fallback_engine
        .send_turn_for_thread(&ws_tid_str, "ws fallback turn")
        .await
        .expect("ws fallback turn");
    let after_lines: Vec<Value> = std::fs::read_to_string(&capture)
        .unwrap()
        .lines()
        .skip(before_count)
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let ws_new_cwd = after_lines
        .iter()
        .find(|v| v.get("method").and_then(Value::as_str) == Some("session/new"))
        .and_then(|v| v["params"]["cwd"].as_str())
        .expect("session/new cwd");
    assert_eq!(Path::new(ws_new_cwd), repo_b.as_path());

    // thread_ops.rs fallback: relative set_thread_cwd ("subdir") when cwd is None resolves against workspace_root (repo_b)!
    let resolved_cd = fallback_engine
        .set_thread_cwd(&ws_tid_str, "subdir")
        .await
        .expect("relative set_thread_cwd");
    assert_eq!(Path::new(&resolved_cd), canon_b_sub.as_path());
    let _ = grp_tid;
    fallback_engine.shutdown().await;
}
