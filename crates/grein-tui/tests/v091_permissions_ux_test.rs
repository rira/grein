use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_tui::app::{
    palette_command_specs, App, AppAction, FocusedPane, PendingPermission, ThreadItem,
};
use grein_tui::engine_port::{
    AgentConfigChoice, AgentConfigOption, AgentProviderInfo, HydratedSession, HydratedThread,
    PermissionDecisionPayload, PermissionDecisionScope, PermissionOption, PtyScreenSnapshot,
    ThreadMeta, TuiEngineEvent, TuiEnginePort, UserPreferencesSnapshot,
};
use grein_tui::runner::{apply_engine_event, draw_frame_mut, run_with_engine_events};
use grein_tui::theme::SettingsModalTab;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::{mpsc, Notify};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn render_screen(app: &mut App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame_mut(&mut terminal, app).unwrap();
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn sample_options() -> Vec<PermissionOption> {
    vec![
        PermissionOption {
            option_id: "opt-allow-once".to_string(),
            name: "Allow once".to_string(),
            kind: "allow_once".to_string(),
        },
        PermissionOption {
            option_id: "opt-allow-always".to_string(),
            name: "Allow always".to_string(),
            kind: "allow_always".to_string(),
        },
        PermissionOption {
            option_id: "opt-reject-once".to_string(),
            name: "Reject once".to_string(),
            kind: "reject_once".to_string(),
        },
        PermissionOption {
            option_id: "opt-reject-always".to_string(),
            name: "Reject always".to_string(),
            kind: "reject_always".to_string(),
        },
    ]
}

#[test]
fn permission_modal_shortcuts_navigation_digit_selection_and_queue_badge() {
    let mut app = App::new();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-1".to_string(),
            description: "Run cargo test --locked".to_string(),
            thread_id: Some("trunk".to_string()),
            tool_name: Some("run_command".to_string()),
            options: sample_options(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-2".to_string(),
            description: "Write Cargo.toml".to_string(),
            thread_id: Some("trunk".to_string()),
            tool_name: Some("write_file".to_string()),
            options: vec![PermissionOption {
                option_id: "opt-only-once".to_string(),
                name: "Allow once".to_string(),
                kind: "allow_once".to_string(),
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-3".to_string(),
            description: "Delete temp file".to_string(),
            thread_id: Some("trunk".to_string()),
            tool_name: Some("rm".to_string()),
            options: sample_options(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-4".to_string(),
            description: "Empty options check".to_string(),
            thread_id: None,
            tool_name: None,
            options: Vec::new(),
        },
    );

    let screen = render_screen(&mut app, 100, 30);
    assert!(screen.contains("Permission Required (1/4)"), "{screen}");
    assert!(screen.contains("Tool: run_command"), "{screen}");
    assert!(screen.contains("Run cargo test --locked"), "{screen}");
    assert!(screen.contains("1. Allow once"), "{screen}");
    assert!(screen.contains("2. Allow always"), "{screen}");
    assert!(screen.contains("3. Reject once (Deny once)"), "{screen}");
    assert!(screen.contains("4. Reject always (Deny always)"), "{screen}");
    assert!(
        !screen.contains("(allow_once)") && !screen.contains("(allow_always)"),
        "raw snake_case option kinds must be humanized:\n{screen}"
    );
    assert!(
        screen.contains("[y] Allow once · [a] Always · [t] Thread · [n] Deny · [Esc] Defer"),
        "{screen}"
    );

    // Move selection down to index 3 (reject_always) via Down/j and back up via Up/k
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char('j')));
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.active_permission().unwrap().selected_idx, 3);
    app.handle_key_event(key(KeyCode::Up));
    app.handle_key_event(key(KeyCode::Char('k')));
    assert_eq!(app.active_permission().unwrap().selected_idx, 1);

    // Out-of-bounds digit does not submit
    app.handle_key_event(key(KeyCode::Char('9')));
    assert_eq!(
        app.active_permission().unwrap().request_id,
        "req-1"
    );

    // Enter submits highlighted option (index 1 -> allow_always) after 400ms grace
    app.expire_active_permission_grace_for_test();
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolvePermissionDecision(
            PermissionDecisionPayload::with_option(
                "req-1",
                true,
                Some("opt-allow-always".to_string()),
                Some(PermissionDecisionScope::Always),
            )
        ))
    );

    // Active is now req-2 (only allow_once option): [t] picks allow_once fallback with Thread scope
    let screen_2 = render_screen(&mut app, 100, 30);
    assert!(screen_2.contains("Permission Required (1/3)"), "{screen_2}");
    app.expire_active_permission_grace_for_test();
    app.handle_key_event(key(KeyCode::Char('t')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolvePermissionDecision(
            PermissionDecisionPayload::with_option(
                "req-2",
                true,
                Some("opt-only-once".to_string()),
                Some(PermissionDecisionScope::Thread),
            )
        ))
    );

    // Active is now req-3: digit '4' submits 4th option (reject_always -> allow=false, Deny)
    app.expire_active_permission_grace_for_test();
    app.handle_key_event(key(KeyCode::Char('4')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolvePermissionDecision(
            PermissionDecisionPayload::with_option(
                "req-3",
                false,
                Some("opt-reject-always".to_string()),
                Some(PermissionDecisionScope::Deny),
            )
        ))
    );

    // Active is now req-4 (empty options): header has no queue badge, Enter defaults to Allow + Once
    let screen_4 = render_screen(&mut app, 100, 30);
    assert!(screen_4.contains("Permission Required "), "{screen_4}");
    assert!(!screen_4.contains("(1/"), "{screen_4}");
    app.expire_active_permission_grace_for_test();
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolvePermissionDecision(
            PermissionDecisionPayload::with_option(
                "req-4",
                true,
                None,
                Some(PermissionDecisionScope::Once),
            )
        ))
    );
    assert!(app.active_permission().is_none());

    // Direct shortcut coverage: y / a / t / n on full options (after 400ms grace), plus Esc defer
    for (k, expected) in [
        (
            key(KeyCode::Char('y')),
            PermissionDecisionPayload::with_option(
                "s-y",
                true,
                Some("opt-allow-once".to_string()),
                Some(PermissionDecisionScope::Once),
            ),
        ),
        (
            key(KeyCode::Char('a')),
            PermissionDecisionPayload::with_option(
                "s-a",
                true,
                Some("opt-allow-always".to_string()),
                Some(PermissionDecisionScope::Always),
            ),
        ),
        (
            key(KeyCode::Char('t')),
            PermissionDecisionPayload::with_option(
                "s-t",
                true,
                Some("opt-allow-always".to_string()),
                Some(PermissionDecisionScope::Thread),
            ),
        ),
        (
            key(KeyCode::Char('n')),
            PermissionDecisionPayload::with_option(
                "s-n",
                false,
                Some("opt-reject-once".to_string()),
                Some(PermissionDecisionScope::Once),
            ),
        ),
    ] {
        app.push_permission(PendingPermission {
            request_id: expected.request_id.clone(),
            description: "Check shortcut".to_string(),
            thread_id: None,
            tool_name: None,
            options: sample_options(),
            selected_idx: 0,
        });
        app.expire_active_permission_grace_for_test();
        app.handle_key_event(k);
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::ResolvePermissionDecision(expected))
        );
    }

    // Esc defers rather than denying, and :permissions brings it back
    app.push_permission(PendingPermission {
        request_id: "s-esc".to_string(),
        description: "Check Esc defer".to_string(),
        thread_id: None,
        tool_name: None,
        options: sample_options(),
        selected_idx: 0,
    });
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.active_permission().is_none());
    assert!(app.pending_actions.is_empty());
    assert_eq!(app.modals.deferred_permission_count(), 1);
    app.open_deferred_permissions();
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("s-esc")
    );
    app.expire_active_permission_grace_for_test();
    app.handle_key_event(key(KeyCode::Char('n')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolvePermissionDecision(
            PermissionDecisionPayload::with_option(
                "s-esc",
                false,
                Some("opt-reject-once".to_string()),
                Some(PermissionDecisionScope::Once),
            )
        ))
    );
}

#[tokio::test]
async fn runner_dispatches_resolve_permission_decision_payload() {
    struct DecisionRecordingEngine {
        tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
        decisions: Mutex<Vec<PermissionDecisionPayload>>,
        notified: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for DecisionRecordingEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t-1".to_string(),
                threads: vec![HydratedThread {
                    id: "t-1".to_string(),
                    title: "Main".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                }],
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("t-2".to_string())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            unreachable!("resolve_permission_decision override should receive payload")
        }
        async fn resolve_permission_decision(
            &self,
            payload: PermissionDecisionPayload,
        ) -> io::Result<()> {
            self.decisions.lock().unwrap().push(payload);
            self.notified.notify_one();
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (tx, rx) = mpsc::unbounded_channel();
            *self.tx.lock().unwrap() = Some(tx);
            Ok(rx)
        }
    }

    let notified = Arc::new(Notify::new());
    let engine = Arc::new(DecisionRecordingEngine {
        tx: Mutex::new(None),
        decisions: Mutex::new(Vec::new()),
        notified: Arc::clone(&notified),
    });
    let mut terminal = Terminal::new(TestBackend::new(100, 28)).unwrap();
    let app = App::new();
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let engine_dyn: Arc<dyn TuiEnginePort> = engine.clone();
    let handle = tokio::spawn(async move {
        run_with_engine_events(&mut terminal, app, engine_dyn, key_rx).await
    });

    // Wait briefly for subscribe_events
    let tx = loop {
        if let Some(tx) = engine.tx.lock().unwrap().clone() {
            break tx;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    tx.send(TuiEngineEvent::PermissionRequested {
        request_id: "perm-dispatch-1".to_string(),
        description: "Run test".to_string(),
        thread_id: Some("t-1".to_string()),
        tool_name: Some("bash".to_string()),
        options: sample_options(),
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(450)).await;

    key_tx
        .send(Event::Key(KeyEvent::new(
            KeyCode::Char('t'),
            KeyModifiers::NONE,
        )))
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), notified.notified())
        .await
        .expect("resolve_permission_decision called");

    let recorded = engine.decisions.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![PermissionDecisionPayload::with_option(
            "perm-dispatch-1",
            true,
            Some("opt-allow-always".to_string()),
            Some(PermissionDecisionScope::Thread),
        )]
    );

    drop(key_tx);
    drop(tx);
    let _ = handle.await;
}

#[test]
fn shift_tab_cycles_mode_and_yields_to_completion_popup() {
    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    app.thread_store.active_thread_id = "t-1".to_string();

    // Without "mode" option -> helpful notice, no SetAgentConfig
    app.handle_key_event(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert!(app.pending_actions.is_empty());
    assert!(app
        .interaction.status_notice
        .as_deref()
        .is_some_and(|n| n.contains("mode")));

    // Populate "mode" option
    app.thread_store.thread_config_options.insert(
        "t-1".to_string(),
        vec![AgentConfigOption {
            id: "mode".to_string(),
            name: "Mode".to_string(),
            category: Some("mode".to_string()),
            current_value: "code".to_string(),
            options: vec![
                AgentConfigChoice {
                    value: "code".to_string(),
                    name: "Code".to_string(),
                    description: None,
                },
                AgentConfigChoice {
                    value: "plan".to_string(),
                    name: "Plan".to_string(),
                    description: None,
                },
            ],
        }],
    );

    // Cycle code -> plan
    app.handle_key_event(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetAgentConfig {
            thread_id: "t-1".to_string(),
            config_id: "mode".to_string(),
            value: "plan".to_string(),
            set_default: false,
        })
    );
    assert_eq!(app.interaction.status_notice.as_deref(), Some("Mode: Plan"));

    // Cycle plan -> code
    app.handle_key_event(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetAgentConfig {
            thread_id: "t-1".to_string(),
            config_id: "mode".to_string(),
            value: "code".to_string(),
            set_default: false,
        })
    );
    assert_eq!(app.interaction.status_notice.as_deref(), Some("Mode: Code"));

    // When completion popup is visible, BackTab yields to completion and does NOT cycle mode
    app.handle_key_event(key(KeyCode::Char('/')));
    app.handle_key_event(key(KeyCode::Char(':')));
    assert!(app
        .composer.composer_completion
        .as_ref()
        .and_then(|c| c.active())
        .is_some());
    app.handle_key_event(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert!(
        app.pending_actions.is_empty(),
        "BackTab must yield to visible completion popup"
    );
}

#[test]
fn sidebar_palette_exposes_mode_model_effort() {
    let specs = palette_command_specs();
    assert!(specs.iter().any(|(cmd, _)| *cmd == "mode"));
    assert!(specs.iter().any(|(cmd, _)| *cmd == "model"));
    assert!(specs.iter().any(|(cmd, _)| *cmd == "effort"));

    let mut app = App::new();
    app.thread_store.active_thread_id = "t-1".to_string();
    app.execute_sidebar_command("mode");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::OpenConfigPicker {
            thread_id: "t-1".to_string(),
            config_id: "mode".to_string(),
        })
    );
}

#[test]
fn settings_modal_tool_approvals_hydrates_renders_and_cycles() {
    let mut app = App::new();
    app.apply_preferences(&UserPreferencesSnapshot {
        tool_approval_policy: "ask".to_string(),
        ..UserPreferencesSnapshot::default()
    });
    assert_eq!(app.ui_prefs.tool_approval_policy, "ask");

    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    // Navigate to last row (Tool approvals when <= 1 agent provider)
    app.handle_key_event(key(KeyCode::End));
    let screen = render_screen(&mut app, 90, 26);
    assert!(screen.contains("Tool approvals"), "{screen}");
    assert!(screen.contains("Ask always"), "{screen}");

    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.tool_approval_policy, "auto");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "tool_approval_policy".to_string(),
            value: "auto".to_string(),
        })
    );
    let auto_screen = render_screen(&mut app, 90, 26);
    assert!(auto_screen.contains("Auto-approve all"), "{auto_screen}");

    app.handle_key_event(key(KeyCode::Char(' ')));
    assert_eq!(app.ui_prefs.tool_approval_policy, "safe");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "tool_approval_policy".to_string(),
            value: "safe".to_string(),
        })
    );
    let safe_screen = render_screen(&mut app, 90, 26);
    assert!(safe_screen.contains("Safe defaults"), "{safe_screen}");

    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.tool_approval_policy, "ask");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "tool_approval_policy".to_string(),
            value: "ask".to_string(),
        })
    );
}

#[test]
fn agent_picker_inherited_cwd_for_respects_workspace_root_and_pty_cwd() {
    let mut app = App::new();
    app.thread_store.threads = vec![ThreadItem {
        id: "t-root".to_string(),
        title: "Root".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store.active_thread_id = "t-root".to_string();
    app.thread_store.thread_meta.insert(
        "t-root".to_string(),
        ThreadMeta {
            thread_id: "t-root".to_string(),
            cwd: None,
            workspace_root: Some("/tmp/ws-root".to_string()),
            ..ThreadMeta::default()
        },
    );

    assert_eq!(
        app.inherited_cwd_for("t-root").as_deref(),
        Some("/tmp/ws-root")
    );

    app.set_agent_providers(vec![AgentProviderInfo {
        id: "codex".to_string(),
        plugin_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        kind: "acp".to_string(),
        available: true,
        executable: None,
        is_default: true,
        install_hint: None,
    }]);
    app.execute_sidebar_command("agent codex");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateAgentThread {
            title: None,
            cwd: Some("/tmp/ws-root".to_string()),
            parent_thread_id: None,
            agent_provider: Some("codex".to_string()),
        })
    );

    // Live PTY cwd fallback when both cwd and workspace_root are None
    app.thread_store.thread_meta.insert(
        "t-pty".to_string(),
        ThreadMeta {
            thread_id: "t-pty".to_string(),
            cwd: None,
            workspace_root: None,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.pty_screens.insert(
        "t-pty".to_string(),
        PtyScreenSnapshot {
            cwd: Some("/tmp/pty-live".to_string()),
            ..PtyScreenSnapshot::default()
        },
    );
    assert_eq!(
        app.inherited_cwd_for("t-pty").as_deref(),
        Some("/tmp/pty-live")
    );
}
