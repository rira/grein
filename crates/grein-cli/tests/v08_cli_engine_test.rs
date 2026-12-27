use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use clap::Parser;
use grein_acp::{
    AcpConfigChoice, AcpConfigOption, AcpImageAttachment, AcpInitializeResult, AcpSessionInfo,
    AcpSlashCommand, AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory,
    DriverEvent,
};
use grein_cli::args::{Cli, Command as CliCommand, DaemonCommand, DaemonStatusArgs};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode, LazyPrefsRepository};
use grein_cli::bootstrap::{engine_deps_for_storage, in_memory_engine};
use grein_cli::daemon::{pid_path_for_socket, run_daemon_with_engine};
use grein_cli::engine::{
    dispatch_json_rpc, AgentTurnPort, EngineClient, EngineError, ImageAttachment, InProcessEngine,
    RegisteredAgentProvider, ShellUseCasePort, TerminalPtyUseCasePort, ThreadUseCasePort,
    UnixSocketEngineClient,
};
use grein_cli::sandbox_prefs::SandboxPreferenceRepository;
use grein_cli::subagent_watch::NoopSubagentObserver;
use grein_core::port::dto::{PlanEntry, PlanEntryStatus, TuiEngineEvent};
use grein_core::port::outbound::PreferenceRepository;
use grein_core::prefs::UserPrefsStore;
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::timeout;

#[derive(Default)]
struct RecordedPrompts {
    new_sessions: Vec<(PathBuf, Option<String>)>,
    prompts: Vec<(String, String, Vec<AcpImageAttachment>)>,
    closed_sessions: Vec<String>,
}

struct V08Driver {
    supports_images: bool,
    running: AtomicBool,
    seq: AtomicU32,
    early_events_on_subscribe: Mutex<Vec<DriverEvent>>,
    session_info_template: Mutex<AcpSessionInfo>,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    recorded: Arc<Mutex<RecordedPrompts>>,
}

impl V08Driver {
    fn new(supports_images: bool, recorded: Arc<Mutex<RecordedPrompts>>) -> Self {
        Self {
            supports_images,
            running: AtomicBool::new(true),
            seq: AtomicU32::new(1),
            early_events_on_subscribe: Mutex::new(Vec::new()),
            session_info_template: Mutex::new(AcpSessionInfo::default()),
            subscribers: Mutex::new(HashMap::new()),
            recorded,
        }
    }

    fn emit(&self, session_id: &str, event: DriverEvent) {
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id) {
            let _ = tx.send(event);
        }
    }
}

#[async_trait]
impl AgentDriver for V08Driver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("v08-stub".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: self.supports_images,
            load_session: false,
            session_capabilities: Default::default(),
            mcp_capabilities: None,
            auth_method_ids: Vec::new(),
        })
    }

    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.recorded
            .lock()
            .unwrap()
            .new_sessions
            .push((cwd.to_path_buf(), system_prompt_append.map(str::to_string)));
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut info = self.session_info_template.lock().unwrap().clone();
        info.session_id = format!("v08-sess-{n}");
        Ok(info)
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        _prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        Ok(self.subscribe_session(session_id))
    }

    async fn respond_permission(
        &self,
        _request_id: Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.recorded
            .lock()
            .unwrap()
            .closed_sessions
            .push(session_id.to_string());
        Ok(())
    }

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let buffered = std::mem::take(&mut *self.early_events_on_subscribe.lock().unwrap());
        for mut ev in buffered {
            match &mut ev {
                DriverEvent::ConfigOptionUpdate {
                    session_id: sid, ..
                }
                | DriverEvent::AvailableCommandsUpdate {
                    session_id: sid, ..
                } => {
                    *sid = session_id.to_string();
                }
                _ => {}
            }
            let _ = tx.send(ev);
        }
        self.subscribers
            .lock()
            .unwrap()
            .insert(session_id.to_string(), tx);
        rx
    }

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        self.submit_prompt_with_images(session_id, prompt, &[])
            .await
    }

    async fn submit_prompt_with_images(
        &self,
        session_id: &str,
        prompt: &str,
        images: &[AcpImageAttachment],
    ) -> Result<(), AgentDriverError> {
        self.recorded.lock().unwrap().prompts.push((
            session_id.to_string(),
            prompt.to_string(),
            images.to_vec(),
        ));
        self.emit(
            session_id,
            DriverEvent::StreamChunk {
                session_id: session_id.to_string(),
                text: format!("ack:{prompt}"),
                parent_tool_use_id: None,
            },
        );
        self.emit(
            session_id,
            DriverEvent::PlanUpdate {
                session_id: session_id.to_string(),
                entries: vec![grein_acp::AcpPlanEntry {
                    content: "step 1".into(),
                    status: "in_progress".into(),
                    priority: None,
                }],
            },
        );
        self.emit(
            session_id,
            DriverEvent::UsageUpdate {
                session_id: session_id.to_string(),
                used: 420,
                size: 10_000,
                parent_tool_use_id: None,
            },
        );
        self.emit(
            session_id,
            DriverEvent::PromptCompleted {
                session_id: session_id.to_string(),
                stop_reason: "end_turn".into(),
                usage: None,
            },
        );
        Ok(())
    }

    async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError> {
        let mut tpl = self.session_info_template.lock().unwrap();
        for opt in &mut tpl.config_options {
            if opt.id == config_id {
                opt.current_value = value.to_string();
            }
        }
        let updated: Vec<AcpConfigOption> = tpl
            .config_options
            .iter()
            .filter(|o| o.id == config_id)
            .cloned()
            .collect();
        let _ = session_id;
        Ok(updated)
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct SharedDriverFactory {
    driver: Arc<V08Driver>,
}

#[async_trait]
impl AgentDriverFactory for SharedDriverFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn make_provider(id: &str, driver: Arc<V08Driver>) -> RegisteredAgentProvider {
    RegisteredAgentProvider {
        id: id.to_string(),
        plugin_id: format!("agent.{id}"),
        display_name: id.to_uppercase(),
        kind: "acp".to_string(),
        available: true,
        executable: Some(format!("/bin/{id}")),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(SharedDriverFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    }
}

#[tokio::test]
async fn test_acp_startup_race_effort_display_names_partial_merge_and_provider_clear() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::open(temp.path().join("session.db")).expect("sqlite"));

    let rec_a = Arc::new(Mutex::new(RecordedPrompts::default()));
    let driver_a = Arc::new(V08Driver::new(false, Arc::clone(&rec_a)));
    *driver_a.session_info_template.lock().unwrap() = AcpSessionInfo {
        session_id: String::new(),
        current_model_id: None,
        current_mode_id: None,
        available_models: Vec::new(),
        available_modes: Vec::new(),
        config_options: vec![
            AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                category: Some("model".into()),
                current_value: "gemini-4-neon-id".into(),
                options: vec![
                    AcpConfigChoice {
                        value: "gemini-4-neon-id".into(),
                        name: "Gemini 4 Neon".into(),
                        description: None,
                    },
                    AcpConfigChoice {
                        value: "gemini-4-flash-id".into(),
                        name: "Gemini 4 Flash".into(),
                        description: None,
                    },
                ],
            },
            AcpConfigOption {
                id: "mode".into(),
                name: "Mode".into(),
                category: Some("mode".into()),
                current_value: "code_mode".into(),
                options: vec![AcpConfigChoice {
                    value: "code_mode".into(),
                    name: "Code".into(),
                    description: None,
                }],
            },
            AcpConfigOption {
                id: "thought_level".into(),
                name: "Thinking".into(),
                category: Some("thought_level".into()),
                current_value: "high_val".into(),
                options: vec![
                    AcpConfigChoice {
                        value: "low_val".into(),
                        name: "Low".into(),
                        description: None,
                    },
                    AcpConfigChoice {
                        value: "high_val".into(),
                        name: "High".into(),
                        description: None,
                    },
                ],
            },
        ],
        available_commands: Vec::new(),
    };

    // Buffered early startup events emitted immediately on subscribe_session!
    *driver_a.early_events_on_subscribe.lock().unwrap() = vec![
        DriverEvent::AvailableCommandsUpdate {
            session_id: String::new(),
            commands: vec![AcpSlashCommand {
                name: "compact".into(),
                description: "Compact context".into(),
                arg_hint: None,
            }],
        },
        // Partial ConfigOptionUpdate updating ONLY model (without resending thought_level or mode!)
        DriverEvent::ConfigOptionUpdate {
            session_id: String::new(),
            config_options: vec![AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                category: Some("model".into()),
                current_value: "gemini-4-flash-id".into(),
                options: Vec::new(),
            }],
        },
    ];

    let rec_b = Arc::new(Mutex::new(RecordedPrompts::default()));
    let driver_b = Arc::new(V08Driver::new(false, Arc::clone(&rec_b)));
    *driver_b.session_info_template.lock().unwrap() = AcpSessionInfo {
        session_id: String::new(),
        current_model_id: Some("claude-4".into()),
        current_mode_id: Some("ask".into()),
        available_models: Vec::new(),
        available_modes: Vec::new(),
        config_options: vec![AcpConfigOption {
            id: "reasoning_effort".into(),
            name: "Reasoning".into(),
            category: Some("reasoning_effort".into()),
            current_value: "max".into(),
            options: vec![AcpConfigChoice {
                value: "max".into(),
                name: "Max".into(),
                description: None,
            }],
        }],
        available_commands: Vec::new(),
    };

    let mut deps = engine_deps_for_storage(storage, temp.path().to_path_buf(), None);
    deps.providers = vec![
        make_provider("alpha", Arc::clone(&driver_a)),
        make_provider("beta", Arc::clone(&driver_b)),
    ];
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    engine.set_state_dir(temp.path().to_path_buf());
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let opts = engine
        .agent_options(&main.thread_id)
        .await
        .expect("agent_options");
    // Give the spawned listener task a brief moment to process buffered early events.
    let mut evs = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    while tokio::time::Instant::now() < deadline {
        match timeout(Duration::from_millis(50), rx.recv()).await {
            Ok(Some(ev)) => {
                let got_meta_flash = matches!(
                    &ev,
                    TuiEngineEvent::AgentMetaUpdated { model: Some(m), .. } if m == "Gemini 4 Flash"
                );
                evs.push(ev);
                if got_meta_flash {
                    break;
                }
            }
            _ => break,
        }
    }

    assert_eq!(opts.config_options.len(), 3);
    // Human display names in initial AgentMetaUpdated:
    assert!(
        evs.iter().any(|e| matches!(
            e,
            TuiEngineEvent::AgentMetaUpdated {
                thread_id,
                model: Some(m),
                mode: Some(md),
                effort: Some(ef),
            } if thread_id == &main.thread_id
                && m == "Gemini 4 Neon"
                && md == "Code"
                && ef == "High"
        )),
        "expected initial human display names, got: {evs:?}"
    );

    // Early buffered AvailableCommandsUpdate must NOT miss get_mut(&thread_id)
    assert!(evs.iter().any(|e| matches!(
        e,
        TuiEngineEvent::AgentCommandsUpdated { thread_id, commands }
            if thread_id == &main.thread_id && commands.len() == 1 && commands[0].name == "compact"
    )), "buffered AvailableCommandsUpdate missed ActiveAcpSession: {evs:?}");

    // Partial ConfigOptionUpdate updated model to "Gemini 4 Flash" WITHOUT wiping thought_level or mode!
    let metas = engine.agent_metadata().await.expect("agent_metadata");
    assert_eq!(metas[0].model.as_deref(), Some("Gemini 4 Flash"));
    assert_eq!(metas[0].mode.as_deref(), Some("Code"));
    assert_eq!(metas[0].effort.as_deref(), Some("High"));
    assert!(metas[0]
        .config_options
        .iter()
        .any(|o| o.id == "thought_level"));
    assert!(metas[0].config_options.iter().any(|o| o.id == "mode"));

    // set_agent_config on thought_level emits updated effort display name
    engine
        .set_agent_config(&main.thread_id, "thought_level", "low_val", false)
        .await
        .expect("set thought_level");
    let metas2 = engine.agent_metadata().await.expect("metas2");
    assert_eq!(metas2[0].effort.as_deref(), Some("Low"));

    // hydrate_session forwards effort in AgentMetaUpdated
    let adapter = EngineClientPort::new_with_mode_and_prefs(
        EngineClient::in_process(Arc::clone(&engine)),
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    let _hydrated = adapter.hydrate_session().await.expect("hydrate");
    let mut adapter_rx = adapter.subscribe_events().await.expect("sub");
    let mut hydrated_evs = Vec::new();
    while let Ok(ev) = adapter_rx.try_recv() {
        hydrated_evs.push(ev);
    }
    assert!(hydrated_evs.iter().any(|e| matches!(
        e,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id,
            model: Some(m),
            mode: Some(md),
            effort: Some(ef),
        } if thread_id == &main.thread_id && m == "Gemini 4 Flash" && md == "Code" && ef == "Low"
    )));

    // Drain rx before switching provider
    while rx.try_recv().is_ok() {}
    engine
        .switch_thread_provider(&main.thread_id, "beta")
        .await
        .expect("switch provider");
    let mut switch_evs = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        switch_evs.push(ev);
    }
    assert!(
        switch_evs.iter().any(|e| matches!(
            e,
            TuiEngineEvent::AgentMetaUpdated {
                thread_id,
                model: None,
                mode: None,
                effort: None,
            } if thread_id == &main.thread_id
        )),
        "switch_thread_provider must clear stale AgentMetaUpdated: {switch_evs:?}"
    );
    assert!(switch_evs.iter().any(|e| matches!(
        e,
        TuiEngineEvent::AgentConfigUpdated { thread_id, config_options }
            if thread_id == &main.thread_id && config_options.is_empty()
    )));

    // Verify `reasoning_effort` category/id on provider beta resolves display name
    engine
        .agent_options(&main.thread_id)
        .await
        .expect("beta options");
    let beta_metas = engine.agent_metadata().await.expect("beta metas");
    assert_eq!(beta_metas[0].effort.as_deref(), Some("Max"));
}

#[tokio::test]
async fn test_reset_thread_session_cwd_attachments_slash_landmarks_and_bang_options() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir_a = temp.path().join("dir_a");
    let dir_b = dir_a.join("sub_b");
    let home_dir = temp.path().join("home");
    let home_sub = home_dir.join("projects");
    std::fs::create_dir_all(&dir_b).expect("mkdir dir_b");
    std::fs::create_dir_all(&home_sub).expect("mkdir home_sub");
    let rc_file = temp.path().join("custom_rc.sh");
    std::fs::write(&rc_file, "GREIN_BANG_RC_LOADED=yes\n").expect("write rc");

    let prefs_db = temp.path().join("prefs.db");
    let prefs_store = UserPrefsStore::open(&prefs_db).expect("prefs");
    prefs_store
        .set_bang_interactive_shell(true)
        .expect("set interactive");
    prefs_store
        .set_bang_shell_rc(Some(&rc_file.to_string_lossy()))
        .expect("set rc");
    drop(prefs_store);

    let storage = Arc::new(SqliteStorage::open(temp.path().join("session.db")).expect("sqlite"));
    let rec = Arc::new(Mutex::new(RecordedPrompts::default()));
    let driver = Arc::new(V08Driver::new(false, Arc::clone(&rec)));

    let mut deps = engine_deps_for_storage(storage, dir_a.clone(), None);
    deps.providers = vec![make_provider("alpha", Arc::clone(&driver))];
    deps.prefs = Some(Arc::new(LazyPrefsRepository::for_path(Some(prefs_db))));

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    engine.set_state_dir(temp.path().to_path_buf());
    let main = engine.ensure_main_thread().await.expect("main");

    // 1. Send turn 1 on main, fork branch, send turn on branch.
    engine
        .send_turn_for_thread(&main.thread_id, "main turn one")
        .await
        .expect("turn 1");
    let branch = engine
        .fork_thread_with_title(Some(&main.thread_id), Some("Side"))
        .await
        .expect("fork");
    engine
        .send_turn_for_thread(&branch.thread_id, "branch turn one")
        .await
        .expect("branch turn");

    // 2. Join branch into live main so pending_landmarks is queued on main.
    engine
        .merge_thread_with_summary(
            &branch.thread_id,
            Some(&main.thread_id),
            Some("joined fact"),
        )
        .await
        .expect("merge");

    // 3. Slash command must NOT get [Joined Context] prepended, leaving landmarks queued!
    engine
        .send_turn_for_thread(&main.thread_id, "  /compact now")
        .await
        .expect("slash turn");
    engine
        .send_turn_for_thread(&main.thread_id, "follow up prompt")
        .await
        .expect("follow up turn");
    {
        let guard = rec.lock().unwrap();
        let p_slash = &guard.prompts[2].1;
        let p_follow = &guard.prompts[3].1;
        assert_eq!(p_slash, "  /compact now");
        assert!(p_follow.starts_with("[Joined Context]\n"));
        assert!(p_follow.contains("joined fact"));
        assert!(p_follow.ends_with("follow up prompt"));
    }

    // 4. Fallback image attachment (supports_image_prompts == false) writes file and prepends [Attached image: ...]
    let png_bytes = b"\x89PNG\r\n\x1a\nhello";
    let att = ImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "data:image/png;base64,iVBORw0KGgpoZWxsbw==".into(),
        label: Some("shot".into()),
    };
    engine
        .send_turn_with_attachments(&main.thread_id, "describe image", &[att])
        .await
        .expect("fallback attachment turn");
    {
        let guard = rec.lock().unwrap();
        let (_, sent_prompt, sent_imgs) = guard.prompts.last().unwrap();
        assert!(sent_imgs.is_empty());
        assert!(sent_prompt.starts_with("[Attached image: "));
        assert!(sent_prompt.ends_with("]\ndescribe image"));
        let path_str = sent_prompt
            .strip_prefix("[Attached image: ")
            .unwrap()
            .split("]\n")
            .next()
            .unwrap();
        let saved = PathBuf::from(path_str);
        assert!(saved.starts_with(temp.path().join("attachments")));
        assert_eq!(saved.extension().and_then(|e| e.to_str()), Some("png"));
        assert_eq!(std::fs::read(&saved).unwrap(), png_bytes);
    }

    // Invalid base64 attachment in fallback mode returns InvalidParams cleanly
    let bad_att = ImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "not!valid!base64".into(),
        label: None,
    };
    assert!(matches!(
        engine
            .send_turn_with_attachments(&main.thread_id, "bad img", &[bad_att])
            .await,
        Err(EngineError::InvalidParams(_))
    ));

    // 5. Native image attachment when supports_image_prompts == true via RPC + UnixSocketEngineClient
    let rec_img = Arc::new(Mutex::new(RecordedPrompts::default()));
    let driver_img = Arc::new(V08Driver::new(true, Arc::clone(&rec_img)));
    let storage_img = Arc::new(SqliteStorage::open(temp.path().join("img.db")).expect("sqlite"));
    let mut deps_img = engine_deps_for_storage(storage_img, dir_a.clone(), None);
    deps_img.providers = vec![make_provider("alpha", Arc::clone(&driver_img))];
    let engine_img = Arc::new(InProcessEngine::with_dependencies(deps_img).expect("engine_img"));
    let main_img = engine_img.ensure_main_thread().await.expect("main_img");
    let sock_img = temp.path().join("img.sock");
    let eng_for_daemon = Arc::clone(&engine_img);
    let sock_clone = sock_img.clone();
    let daemon_task = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, eng_for_daemon).await;
    });
    for _ in 0..50 {
        if sock_img.exists() && UnixStream::connect(&sock_img).is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let sock_client = UnixSocketEngineClient::connect(&sock_img)
        .await
        .expect("connect");
    sock_client
        .send_turn_with_attachments(
            &main_img.thread_id,
            "inspect",
            &[ImageAttachment {
                mime_type: "image/jpeg".into(),
                data_base64: "data:image/jpeg;base64,/9j/4AAQ".into(),
                label: None,
            }],
        )
        .await
        .expect("native image turn over socket");
    {
        let guard = rec_img.lock().unwrap();
        assert_eq!(guard.prompts.len(), 1);
        assert_eq!(guard.prompts[0].1, "inspect");
        assert_eq!(guard.prompts[0].2.len(), 1);
        assert_eq!(guard.prompts[0].2[0].mime_type, "image/jpeg");
        assert_eq!(guard.prompts[0].2[0].data_base64, "/9j/4AAQ");
    }

    // 6. set_thread_cwd (relative + ~ + invalid + Group rejection + ACP session close)
    let resolved_rel = sock_client
        .set_thread_cwd(&main_img.thread_id, "sub_b")
        .await
        .expect("set relative cwd");
    assert_eq!(
        PathBuf::from(&resolved_rel),
        std::fs::canonicalize(&dir_b).unwrap()
    );
    // Closed stale ACP session when cwd changed, so next turn opens new session in dir_b
    sock_client
        .send_turn_for_thread(&main_img.thread_id, "after cd")
        .await
        .expect("turn after cd");
    {
        let guard = rec_img.lock().unwrap();
        assert_eq!(guard.closed_sessions.len(), 1);
        assert_eq!(guard.new_sessions.len(), 2);
        assert_eq!(
            std::fs::canonicalize(&guard.new_sessions[1].0).unwrap(),
            std::fs::canonicalize(&dir_b).unwrap()
        );
    }

    // Group thread rejects set_thread_cwd and reset_thread_session
    let grp = engine.create_group(Some("Grp"), None).await.expect("group");
    assert!(matches!(
        engine.set_thread_cwd(&grp.thread_id, ".").await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine.reset_thread_session(&grp.thread_id).await,
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine
            .set_thread_cwd(&main.thread_id, "does-not-exist")
            .await,
        Err(EngineError::InvalidParams(_))
    ));

    // ~ expansion via env HOME
    let old_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home_dir);
    let resolved_tilde = engine
        .set_thread_cwd(&main.thread_id, "~/projects")
        .await
        .expect("tilde cwd");
    match old_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    assert_eq!(
        PathBuf::from(&resolved_tilde),
        std::fs::canonicalize(&home_sub).unwrap()
    );

    // 7. reset_thread_session (/clear) clears main transcript & ACP session without breaking branch FK/metadata!
    let mut rx = engine.subscribe_tui_events();
    let adapter = EngineClientPort::new_with_mode_and_prefs(
        EngineClient::in_process(Arc::clone(&engine)),
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    adapter
        .reset_thread_session(&main.thread_id)
        .await
        .expect("reset main via adapter");

    let main_transcript = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("main transcript");
    assert!(
        main_transcript.is_empty(),
        "reset must clear main transcript, got {main_transcript:?}"
    );
    let branch_transcript = engine
        .get_thread_transcript(&branch.thread_id)
        .await
        .expect("branch transcript");
    assert_eq!(
        branch_transcript.len(),
        2,
        "branch turns must remain intact"
    );
    let metas_after_reset = engine.thread_metadata().await.expect("thread_metadata");
    assert!(metas_after_reset
        .iter()
        .any(|m| m.thread_id == branch.thread_id
            && m.parent_thread_id.as_deref() == Some(&main.thread_id)));

    let mut reset_evs = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        reset_evs.push(ev);
    }
    assert!(reset_evs.iter().any(|e| matches!(
        e,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id,
            model: None,
            mode: None,
            effort: None,
        } if thread_id == &main.thread_id
    )));
    assert!(reset_evs.iter().any(|e| matches!(
        e,
        TuiEngineEvent::PlanUpdated { thread_id, entries }
            if thread_id == &main.thread_id && entries.is_empty()
    )));
    assert!(reset_evs.iter().any(|e| matches!(
        e,
        TuiEngineEvent::ContextUsageUpdated { thread_id, usage }
            if thread_id == &main.thread_id && usage.used_tokens == 0 && usage.window_tokens == 0
    )));

    // Next turn on main spawns clean ACP session without old turns in systemPrompt append.
    engine
        .send_turn_for_thread(&main.thread_id, "fresh start")
        .await
        .expect("fresh turn");
    {
        let guard = rec.lock().unwrap();
        let last_append = guard
            .new_sessions
            .last()
            .unwrap()
            .1
            .as_deref()
            .unwrap_or("");
        assert!(
            !last_append.contains("main turn one"),
            "fresh session after reset must not include cleared turns: {last_append}"
        );
    }

    // 8. Bang shell command uses PreferenceRepository's bang_interactive_shell + bang_shell_rc
    let shell_res = engine
        .run_shell_command(&main.thread_id, "printf '%s' \"$GREIN_BANG_RC_LOADED\"")
        .await
        .expect("bang shell");
    assert_eq!(shell_res.exit_code, 0);
    assert!(
        shell_res.stdout.contains("yes"),
        "expected bang_shell_rc env var in stdout, got: {:?}",
        shell_res
    );

    // Also test RPC method dispatch for reset_thread & set_thread_cwd
    let rpc_reset = dispatch_json_rpc(
        engine_img.as_ref(),
        &json!({"jsonrpc":"2.0","id":9,"method":"session.reset_thread","params":{"thread_id":main_img.thread_id}}).to_string(),
    )
    .await;
    let rpc_reset_val: Value = serde_json::from_str(&rpc_reset).unwrap();
    assert_eq!(rpc_reset_val["result"]["ok"], true);
    let _ = PlanEntry {
        content: String::new(),
        status: PlanEntryStatus::Pending,
        priority: None,
    };

    daemon_task.abort();
}

fn grein_bin() -> Command {
    if let Ok(bin) = std::env::var("CARGO_BIN_EXE_grein") {
        Command::new(bin)
    } else {
        Command::new(env!("CARGO_BIN_EXE_grein"))
    }
}

fn configure_isolated_env(cmd: &mut Command, root: &Path, prefs_db: &Path) {
    let xdg_root = root.join("xdg");
    cmd.env("GREIN_STATE_DIR", xdg_root.join("state"))
        .env("GREIN_RUNTIME_DIR", xdg_root.join("run"))
        .env("GREIN_DATA_DIR", xdg_root.join("data"))
        .env("GREIN_CACHE_DIR", xdg_root.join("cache"))
        .env("GREIN_CONFIG_DB", prefs_db)
        .env("XDG_STATE_HOME", xdg_root.join("state"))
        .env("XDG_RUNTIME_DIR", xdg_root.join("run"))
        .env("XDG_DATA_HOME", xdg_root.join("data"))
        .env("XDG_CACHE_HOME", xdg_root.join("cache"))
        .env("XDG_CONFIG_HOME", xdg_root.join("config"))
        .env("HOME", xdg_root.join("home"));
}

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn wait_for_socket(sock: &Path) {
    let pid_file = pid_path_for_socket(sock);
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if sock.exists() && UnixStream::connect(sock).is_ok() {
            let raw_pid = std::fs::read_to_string(&pid_file).unwrap_or_else(|err| {
                panic!(
                    "pid file {} must exist and be readable immediately once socket {} accepts connections: {err}",
                    pid_file.display(),
                    sock.display()
                )
            });
            let pid: u32 = raw_pid.trim().parse::<u32>().unwrap_or_else(|err| {
                panic!(
                    "pid file {} must contain a valid u32 once socket {} accepts connections (got {raw_pid:?}): {err}",
                    pid_file.display(),
                    sock.display()
                )
            });
            assert!(
                pid > 0,
                "pid file {} must contain a positive PID (got {pid})",
                pid_file.display()
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for socket {}", sock.display());
}

#[test]
fn test_args_parse_daemon_subcommands_and_sandbox_flag() {
    let bare = Cli::try_parse_from(["grein", "daemon", "--socket", "/tmp/a.sock"]).unwrap();
    assert!(!bare.sandbox);
    assert!(matches!(
        bare.command,
        Some(CliCommand::Daemon(ref d)) if d.command.is_none() && d.socket == Some(PathBuf::from("/tmp/a.sock"))
    ));

    let stop = Cli::try_parse_from(["grein", "daemon", "stop", "--socket", "/tmp/a.sock"]).unwrap();
    assert!(matches!(
        stop.command,
        Some(CliCommand::Daemon(ref d)) if d.command == Some(DaemonCommand::Stop) && d.socket == Some(PathBuf::from("/tmp/a.sock"))
    ));

    let restart = Cli::try_parse_from(["grein", "daemon", "restart"]).unwrap();
    assert!(matches!(
        restart.command,
        Some(CliCommand::Daemon(ref d)) if d.command == Some(DaemonCommand::Restart)
    ));

    let status = Cli::try_parse_from(["grein", "daemon", "status", "--json"]).unwrap();
    assert!(matches!(
        status.command,
        Some(CliCommand::Daemon(ref d))
            if d.command == Some(DaemonCommand::Status(DaemonStatusArgs { json: true }))
    ));

    let sandbox = Cli::try_parse_from(["grein", "--sandbox", "--menu"]).unwrap();
    assert!(sandbox.sandbox);
    assert!(sandbox.menu);
}

#[test]
fn test_daemon_start_status_stop_restart_and_stale_cleanup_cli() {
    let temp = tempfile::tempdir().expect("tempdir");
    let prefs_db = temp.path().join("prefs.db");
    let sock = temp.path().join("test.sock");
    let pid_file = pid_path_for_socket(&sock);

    // 1. Start daemon
    let mut start_cmd = grein_bin();
    configure_isolated_env(&mut start_cmd, temp.path(), &prefs_db);
    let child1 = start_cmd
        .args(["daemon", "start", "--socket"])
        .arg(&sock)
        .current_dir(temp.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn daemon start");
    let mut guard1 = ChildGuard(Some(child1));
    wait_for_socket(&sock);
    assert!(
        pid_file.exists(),
        "daemon must write .pid file next to socket"
    );
    let pid1: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    // 2. daemon status --json reports running
    let mut status_cmd = grein_bin();
    configure_isolated_env(&mut status_cmd, temp.path(), &prefs_db);
    let st_out = status_cmd
        .args(["daemon", "status", "--socket"])
        .arg(&sock)
        .arg("--json")
        .output()
        .expect("daemon status");
    assert!(st_out.status.success());
    let st_json: Value = serde_json::from_slice(&st_out.stdout).unwrap();
    assert_eq!(st_json["running"], true);
    assert_eq!(st_json["pid"], pid1);
    assert_eq!(st_json["pid_alive"], true);
    assert_eq!(st_json["socket_reachable"], true);

    // 3. daemon restart stops pid1 and starts pid2 on the same socket
    let mut restart_cmd = grein_bin();
    configure_isolated_env(&mut restart_cmd, temp.path(), &prefs_db);
    let child2 = restart_cmd
        .args(["daemon", "restart", "--socket"])
        .arg(&sock)
        .current_dir(temp.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn daemon restart");
    let mut guard2 = ChildGuard(Some(child2));

    let deadline = Instant::now() + Duration::from_secs(15);
    let pid2 = loop {
        if let Ok(raw) = std::fs::read_to_string(&pid_file) {
            if let Ok(p) = raw.trim().parse::<u32>() {
                if p != pid1 && UnixStream::connect(&sock).is_ok() {
                    break p;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "daemon restart did not take over socket"
        );
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_ne!(pid1, pid2);
    let _ = guard1.0.take().unwrap().wait();

    // Verify new daemon responds to JSON-RPC ping
    let mut stream = UnixStream::connect(&sock).expect("connect restarted");
    stream
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session.ping\",\"params\":{}}\n")
        .unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    assert!(line.contains("pong"));

    // 4. daemon stop stops pid2 and removes .pid and .sock
    let mut stop_cmd = grein_bin();
    configure_isolated_env(&mut stop_cmd, temp.path(), &prefs_db);
    let stop_out = stop_cmd
        .args(["daemon", "stop", "--socket"])
        .arg(&sock)
        .output()
        .expect("daemon stop");
    assert!(
        stop_out.status.success(),
        "stop failed: {}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
    let _ = guard2.0.take().unwrap().wait();
    assert!(!sock.exists(), "socket must be removed after stop");
    assert!(!pid_file.exists(), "pid file must be removed after stop");

    // 5. Stale pid + real stale Unix socket cleanup (regular file at socket path is refused)
    std::fs::write(&pid_file, "9999999\n").unwrap();
    std::fs::write(&sock, "not-a-socket").unwrap();
    let mut untrusted_stop = grein_bin();
    configure_isolated_env(&mut untrusted_stop, temp.path(), &prefs_db);
    let untrusted_out = untrusted_stop
        .args(["daemon", "stop", "--socket"])
        .arg(&sock)
        .output()
        .expect("untrusted stop");
    assert!(
        !untrusted_out.status.success(),
        "must refuse removing regular file at socket path"
    );
    assert!(
        sock.exists(),
        "regular file at socket path must be preserved"
    );
    assert!(
        pid_file.exists(),
        "pid file must be preserved when socket path is untrusted"
    );
    std::fs::remove_file(&sock).unwrap();

    drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
    let mut stale_stop = grein_bin();
    configure_isolated_env(&mut stale_stop, temp.path(), &prefs_db);
    let stale_out = stale_stop
        .args(["daemon", "stop", "--socket"])
        .arg(&sock)
        .output()
        .expect("stale stop");
    assert!(
        stale_out.status.success(),
        "stale stop failed: {}",
        String::from_utf8_lossy(&stale_out.stderr)
    );
    assert!(!sock.exists());
    assert!(!pid_file.exists());
}

#[test]
fn test_sandbox_mode_overlay_and_ephemeral_cleanup() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = temp.path().join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    let prefs_db = temp.path().join("real_prefs.db");

    // Seed real preferences DB
    let real_store = UserPrefsStore::open(&prefs_db).expect("open real prefs");
    real_store.set_theme("nord").expect("set theme");
    real_store.set_ui_pref("compact", "true").expect("set ui");
    drop(real_store);

    // 1. Unit-level SandboxPreferenceRepository overlay: reads real prefs, writes stay in memory only
    let overlay = SandboxPreferenceRepository::from_path(Some(&prefs_db)).expect("overlay");
    assert_eq!(overlay.theme().unwrap().as_deref(), Some("nord"));
    assert_eq!(
        overlay.get("ui", "compact").unwrap().as_deref(),
        Some("true")
    );
    overlay.set_theme("dracula").unwrap();
    overlay.set_ui_pref("compact", "false").unwrap();
    assert_eq!(overlay.theme().unwrap().as_deref(), Some("dracula"));

    let verify_real = UserPrefsStore::open(&prefs_db).expect("reopen real");
    assert_eq!(verify_real.theme().unwrap().as_deref(), Some("nord"));
    assert_eq!(
        verify_real.get("ui", "compact").unwrap().as_deref(),
        Some("true")
    );
    drop(verify_real);

    // 2. CLI `grein --sandbox status --json`: ephemeral state/db/socket removed on exit, no persistent state created
    let mut status_cmd = grein_bin();
    configure_isolated_env(&mut status_cmd, temp.path(), &prefs_db);
    let status_out = status_cmd
        .args(["--sandbox", "status", "--json"])
        .current_dir(&ws)
        .output()
        .expect("sandbox status");
    assert!(status_out.status.success());
    let status_json: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    let sb_state_dir = PathBuf::from(status_json["state_dir"].as_str().unwrap());
    let sb_db_path = PathBuf::from(status_json["db_path"].as_str().unwrap());
    let sb_sock_path = PathBuf::from(status_json["socket_path"].as_str().unwrap());
    assert!(
        !sb_state_dir.starts_with(temp.path().join("xdg")),
        "must use ephemeral temp dir, got {}",
        sb_state_dir.display()
    );
    assert!(
        !sb_state_dir.exists(),
        "ephemeral sandbox state_dir must be cleaned up on exit"
    );
    assert!(!sb_db_path.exists());
    assert!(!sb_sock_path.exists());
    assert_eq!(status_json["socket_reachable"], false);
    assert!(
        !temp.path().join("xdg/state").exists(),
        "sandbox must not create persistent xdg state"
    );

    // 3. CLI `grein --sandbox settings export` reads real prefs, while `settings import` does NOT write to disk!
    let mut export_cmd = grein_bin();
    configure_isolated_env(&mut export_cmd, temp.path(), &prefs_db);
    let exp_out = export_cmd
        .args(["--sandbox", "settings", "export", "--format", "json"])
        .current_dir(&ws)
        .output()
        .expect("sandbox settings export");
    assert!(exp_out.status.success());
    let exp_json: Value = serde_json::from_slice(&exp_out.stdout).unwrap();
    assert_eq!(exp_json["preferences"]["theme"]["name"], "nord");

    let patch_file = temp.path().join("mutate.toml");
    std::fs::write(
        &patch_file,
        "[theme]\nname = \"gruvbox\"\n[ui]\ncompact = \"false\"\n",
    )
    .unwrap();
    let mut import_cmd = grein_bin();
    configure_isolated_env(&mut import_cmd, temp.path(), &prefs_db);
    let imp_out = import_cmd
        .args(["--sandbox", "settings", "import"])
        .arg(&patch_file)
        .current_dir(&ws)
        .output()
        .expect("sandbox settings import");
    assert!(imp_out.status.success());

    // Real prefs DB on disk must remain untouched!
    let verify_real_after = UserPrefsStore::open(&prefs_db).expect("reopen real after import");
    assert_eq!(verify_real_after.theme().unwrap().as_deref(), Some("nord"));
    assert_eq!(
        verify_real_after.get("ui", "compact").unwrap().as_deref(),
        Some("true")
    );
}

#[test]
fn test_sandbox_prefs_loads_from_read_only_dir_without_sidecars() {
    use std::os::unix::fs::PermissionsExt;

    struct RestorePermsGuard {
        dir: PathBuf,
        file: PathBuf,
    }
    impl Drop for RestorePermsGuard {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::set_permissions(&self.file, std::fs::Permissions::from_mode(0o644));
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let ro_dir = temp.path().join("ro_prefs");
    std::fs::create_dir_all(&ro_dir).expect("mkdir ro_prefs");
    let prefs_db = ro_dir.join("grein.db");

    let store = UserPrefsStore::open(&prefs_db).expect("seed prefs");
    store.set_theme("tokyo-night").expect("set theme");
    store.set_ui_pref("dense", "true").expect("set ui");
    drop(store);

    for sidecar in ["grein.db-wal", "grein.db-shm"] {
        let p = ro_dir.join(sidecar);
        if p.exists() {
            std::fs::remove_file(p).expect("remove sidecar before chmod");
        }
    }

    std::fs::set_permissions(&prefs_db, std::fs::Permissions::from_mode(0o444))
        .expect("chmod 0444 prefs_db");
    std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555))
        .expect("chmod 0555 ro_dir");
    let _guard = RestorePermsGuard {
        dir: ro_dir.clone(),
        file: prefs_db.clone(),
    };

    let overlay = SandboxPreferenceRepository::from_path(Some(&prefs_db))
        .expect("loading sandbox prefs from 0555 directory must succeed");
    assert_eq!(overlay.theme().unwrap().as_deref(), Some("tokyo-night"));
    assert_eq!(overlay.get("ui", "dense").unwrap().as_deref(), Some("true"));

    overlay
        .set_theme("catppuccin")
        .expect("in-memory write succeeds");
    assert_eq!(overlay.theme().unwrap().as_deref(), Some("catppuccin"));

    assert!(
        !ro_dir.join("grein.db-wal").exists(),
        "must leave zero -wal sidecars"
    );
    assert!(
        !ro_dir.join("grein.db-shm").exists(),
        "must leave zero -shm sidecars"
    );

    let ws = temp.path().join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    let mut export_cmd = grein_bin();
    configure_isolated_env(&mut export_cmd, temp.path(), &prefs_db);
    let exp_out = export_cmd
        .args(["--sandbox", "settings", "export", "--format", "json"])
        .current_dir(&ws)
        .output()
        .expect("sandbox settings export on 0555 dir");
    assert!(
        exp_out.status.success(),
        "sandbox export failed on 0555 dir: {}",
        String::from_utf8_lossy(&exp_out.stderr)
    );
    let exp_json: Value = serde_json::from_slice(&exp_out.stdout).expect("valid json");
    assert_eq!(exp_json["preferences"]["theme"]["name"], "tokyo-night");
    assert!(!ro_dir.join("grein.db-wal").exists());
    assert!(!ro_dir.join("grein.db-shm").exists());
}

#[tokio::test]
async fn test_daemon_start_rejects_live_socket_without_clobbering_pid_or_socket() {
    let temp = tempfile::tempdir().expect("tempdir");
    let prefs_db = temp.path().join("prefs.db");
    let sock = temp.path().join("live.sock");
    let pid_file = pid_path_for_socket(&sock);

    let mut start_cmd = grein_bin();
    configure_isolated_env(&mut start_cmd, temp.path(), &prefs_db);
    let child1 = start_cmd
        .args(["daemon", "start", "--socket"])
        .arg(&sock)
        .current_dir(temp.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn first daemon");
    let mut guard1 = ChildGuard(Some(child1));
    wait_for_socket(&sock);

    let original_pid = std::fs::read_to_string(&pid_file).expect("read original pid file");
    assert!(!original_pid.trim().is_empty());

    // Starting a second daemon CLI against the active socket must fail and preserve socket & .pid
    let mut dup_cmd = grein_bin();
    configure_isolated_env(&mut dup_cmd, temp.path(), &prefs_db);
    let dup_child = dup_cmd
        .args(["daemon", "start", "--socket"])
        .arg(&sock)
        .current_dir(temp.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn duplicate daemon start");
    let mut dup_guard = ChildGuard(Some(dup_child));
    let deadline = Instant::now() + Duration::from_secs(5);
    let dup_status = loop {
        if let Some(status) = dup_guard
            .0
            .as_mut()
            .unwrap()
            .try_wait()
            .expect("poll dup daemon")
        {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "duplicate daemon start hung instead of exiting with error"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let dup_out = dup_guard
        .0
        .take()
        .unwrap()
        .wait_with_output()
        .expect("collect dup daemon output");
    assert!(
        !dup_status.success(),
        "second daemon start against active socket must fail"
    );
    let stderr = String::from_utf8_lossy(&dup_out.stderr);
    assert!(
        stderr.contains("already running"),
        "expected 'already running' error, got: {stderr}"
    );

    // Original socket & pid file must remain intact and responsive
    assert!(sock.exists(), "original socket must remain intact");
    assert_eq!(
        std::fs::read_to_string(&pid_file).expect("pid file after duplicate start"),
        original_pid,
        "original .pid file must not be overwritten or deleted"
    );
    let mut stream = UnixStream::connect(&sock).expect("original daemon must still answer");
    stream
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session.ping\",\"params\":{}}\n")
        .unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    assert!(line.contains("pong"));

    // In-process run_daemon_with_engine against active socket must also return Err and preserve socket & .pid
    let eng2: Arc<dyn grein_cli::engine::GreinEngine> =
        Arc::new(in_memory_engine().expect("in-memory engine"));
    let in_proc_err = run_daemon_with_engine(sock.clone(), eng2)
        .await
        .expect_err("in-process daemon start on active socket must fail");
    assert!(
        in_proc_err.to_string().contains("already running"),
        "unexpected error: {in_proc_err}"
    );
    assert!(
        sock.exists(),
        "socket must remain intact after in-process conflict"
    );
    assert_eq!(
        std::fs::read_to_string(&pid_file).expect("pid file after in-process conflict"),
        original_pid
    );

    // Stop original daemon cleanly
    let mut stop_cmd = grein_bin();
    configure_isolated_env(&mut stop_cmd, temp.path(), &prefs_db);
    let stop_out = stop_cmd
        .args(["daemon", "stop", "--socket"])
        .arg(&sock)
        .output()
        .expect("stop original daemon");
    assert!(stop_out.status.success());
    let _ = guard1.0.take().unwrap().wait();

    // Stale unconnectable Unix socket left behind on disk must still be cleaned up on daemon start
    let stale_listener = std::os::unix::net::UnixListener::bind(&sock).expect("bind stale socket");
    drop(stale_listener);
    assert!(sock.exists(), "stale socket file remains on disk");
    let mut restart_stale = grein_bin();
    configure_isolated_env(&mut restart_stale, temp.path(), &prefs_db);
    let child3 = restart_stale
        .args(["daemon", "start", "--socket"])
        .arg(&sock)
        .current_dir(temp.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn daemon over stale socket");
    let mut guard3 = ChildGuard(Some(child3));
    wait_for_socket(&sock);
    let mut stop3 = grein_bin();
    configure_isolated_env(&mut stop3, temp.path(), &prefs_db);
    assert!(stop3
        .args(["daemon", "stop", "--socket"])
        .arg(&sock)
        .output()
        .expect("stop daemon3")
        .status
        .success());
    let _ = guard3.0.take().unwrap().wait();
}

#[tokio::test]
async fn test_reset_thread_session_legacy_root_with_sibling_and_fork_resets_to_zero() {
    use grein_core::model::{AuthorRole, ConversationNode, NodeId};
    use grein_core::port::outbound::SessionRepository;

    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::open(temp.path().join("legacy.db")).expect("sqlite"));

    // Seed legacy offline turns BEFORE ensure_main_thread (parent_node_id is a User node, not internal root)
    let first_user = ConversationNode::new(
        NodeId::new(),
        None::<NodeId>,
        AuthorRole::User,
        "legacy first user prompt".to_string(),
    );
    let first_agent = ConversationNode::new(
        NodeId::new(),
        Some(first_user.id),
        AuthorRole::Assistant,
        "legacy first agent reply".to_string(),
    );
    storage.insert_node(&first_user).expect("insert first_user");
    storage
        .insert_node(&first_agent)
        .expect("insert first_agent");

    let rec = Arc::new(Mutex::new(RecordedPrompts::default()));
    let driver = Arc::new(V08Driver::new(false, Arc::clone(&rec)));
    let repo: Arc<dyn SessionRepository> = Arc::clone(&storage) as Arc<dyn SessionRepository>;
    let mut deps = engine_deps_for_storage(repo, temp.path().to_path_buf(), None);
    deps.providers = vec![make_provider("alpha", Arc::clone(&driver))];

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    let main = engine.ensure_main_thread().await.expect("ensure main");
    assert_eq!(
        engine
            .get_thread_transcript(&main.thread_id)
            .await
            .expect("initial transcript")
            .len(),
        2
    );

    // Create a sibling shell/terminal thread under the ProfileRoot + Main hierarchy
    let shell = engine
        .create_terminal(Some(&main.thread_id), Some("Sibling Shell"), None, 24, 80)
        .await
        .expect("create sibling terminal");
    assert_eq!(engine.list_threads().await.expect("list_threads").len(), 3);

    // Resetting legacy main thread with sibling thread present must NOT leak the first turn!
    engine
        .reset_thread_session(&main.thread_id)
        .await
        .expect("reset legacy main thread");

    let after_reset = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("transcript after reset");
    assert!(
        after_reset.is_empty(),
        "reset must clear all turns including legacy first turn, got: {after_reset:?}"
    );
    let metas = engine
        .thread_metadata()
        .await
        .expect("metadata after reset");
    assert_eq!(metas.len(), 3);
    assert!(metas.iter().any(|m| m.thread_id == shell.thread_id
        && m.parent_thread_id.as_deref() == Some(&main.thread_id)));

    // Also verify legacy root thread + forked agent branch (FKs & branch turns preserved!)
    let temp2 = tempfile::tempdir().expect("tempdir2");
    let storage2 =
        Arc::new(SqliteStorage::open(temp2.path().join("legacy_fork.db")).expect("sqlite2"));
    let u2 = ConversationNode::new(
        NodeId::new(),
        None::<NodeId>,
        AuthorRole::User,
        "legacy root user".to_string(),
    );
    let a2 = ConversationNode::new(
        NodeId::new(),
        Some(u2.id),
        AuthorRole::Assistant,
        "legacy root agent".to_string(),
    );
    storage2.insert_node(&u2).expect("insert u2");
    storage2.insert_node(&a2).expect("insert a2");

    let rec2 = Arc::new(Mutex::new(RecordedPrompts::default()));
    let driver2 = Arc::new(V08Driver::new(false, Arc::clone(&rec2)));
    let repo2: Arc<dyn SessionRepository> = Arc::clone(&storage2) as Arc<dyn SessionRepository>;
    let mut deps2 = engine_deps_for_storage(repo2, temp2.path().to_path_buf(), None);
    deps2.providers = vec![make_provider("alpha", Arc::clone(&driver2))];
    let engine2 = Arc::new(InProcessEngine::with_dependencies(deps2).expect("engine2"));
    let main2 = engine2.ensure_main_thread().await.expect("main2");
    let branch2 = engine2
        .fork_thread_with_title(Some(&main2.thread_id), Some("Legacy Fork"))
        .await
        .expect("fork2");
    engine2
        .send_turn_for_thread(&branch2.thread_id, "branch turn")
        .await
        .expect("branch turn");

    engine2
        .reset_thread_session(&main2.thread_id)
        .await
        .expect("reset legacy main2 with fork");
    assert!(
        engine2
            .get_thread_transcript(&main2.thread_id)
            .await
            .expect("main2 transcript")
            .is_empty(),
        "main2 must reset to 0 turns with forked branch present"
    );
    let branch2_turns = engine2
        .get_thread_transcript(&branch2.thread_id)
        .await
        .expect("branch2 transcript");
    assert_eq!(
        branch2_turns.len(),
        2,
        "forked branch turns must remain intact"
    );
    let metas2 = engine2.thread_metadata().await.expect("metas2");
    assert!(metas2.iter().any(|m| m.thread_id == branch2.thread_id
        && m.parent_thread_id.as_deref() == Some(&main2.thread_id)));

    // Resetting the forked branch itself must preserve its parent_thread_id and clear only branch-local turns
    engine2
        .reset_thread_session(&branch2.thread_id)
        .await
        .expect("reset branch2");
    assert!(engine2
        .get_thread_transcript(&branch2.thread_id)
        .await
        .expect("branch2 after reset")
        .is_empty());
    let metas2_after_branch_reset = engine2
        .thread_metadata()
        .await
        .expect("metas2 after branch reset");
    assert!(metas2_after_branch_reset
        .iter()
        .any(|m| m.thread_id == branch2.thread_id
            && m.parent_thread_id.as_deref() == Some(&main2.thread_id)));
}
