use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::port::dto::{
    AgentSlashCommand, HydratedSession, HydratedThread, ProviderQuotaBucket, ProviderQuotaGroup,
    ProviderQuotaSnapshot, ThreadMeta,
};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction};
use grein_tui::engine_port::{TuiEngineEvent, TuiEnginePort};
use grein_tui::runner::run_with_engine_events;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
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

struct QuotaMockEngine {
    quota_result: Result<Option<ProviderQuotaSnapshot>, String>,
    prompts: Arc<Mutex<Vec<(String, String)>>>,
    quota_calls: Arc<Mutex<Vec<Option<String>>>>,
}

#[async_trait::async_trait]
impl TuiEnginePort for QuotaMockEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "t-agy".to_string(),
            threads: vec![HydratedThread {
                id: "t-agy".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        })
    }

    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(vec![ThreadMeta {
            thread_id: "t-agy".to_string(),
            kind: ThreadKind::Agent,
            agent_provider: Some("agy".to_string()),
            ..ThreadMeta::default()
        }])
    }

    async fn send_turn(&self, thread_id: &str, prompt: &str) -> io::Result<()> {
        self.prompts
            .lock()
            .unwrap()
            .push((thread_id.to_string(), prompt.to_string()));
        Ok(())
    }

    async fn fork_thread(&self, _tid: &str, _a: &str) -> io::Result<String> {
        Ok(String::new())
    }

    async fn merge_thread(&self, _s: &str, _t: &str) -> io::Result<()> {
        Ok(())
    }

    async fn resolve_permission(&self, _r: &str, _a: bool) -> io::Result<()> {
        Ok(())
    }

    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (_tx, rx) = mpsc::unbounded_channel();
        Ok(rx)
    }

    async fn provider_quota(
        &self,
        thread_id: Option<&str>,
    ) -> io::Result<Option<ProviderQuotaSnapshot>> {
        self.quota_calls
            .lock()
            .unwrap()
            .push(thread_id.map(str::to_string));
        match &self.quota_result {
            Ok(snap) => Ok(snap.clone()),
            Err(msg) => Err(io::Error::other(msg.clone())),
        }
    }
}

#[tokio::test]
async fn colon_usage_and_agy_bare_usage_fetch_and_render_weekly_and_5h_quota() {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let quota_calls = Arc::new(Mutex::new(Vec::new()));
    let engine: Arc<dyn TuiEnginePort> = Arc::new(QuotaMockEngine {
        quota_result: Ok(Some(ProviderQuotaSnapshot {
            provider_id: "agy".into(),
            provider_display_name: "Antigravity".into(),
            groups: vec![
                ProviderQuotaGroup {
                    name: "Gemini Models".into(),
                    description: None,
                    buckets: vec![
                        ProviderQuotaBucket {
                            id: "gemini-weekly".into(),
                            name: "Weekly Limit Remaining".into(),
                            window: "weekly".into(),
                            remaining_fraction: 0.99,
                            reset_time: Some("2026-12-19T21:52:48Z".into()),
                            description: None,
                        },
                        ProviderQuotaBucket {
                            id: "gemini-5h".into(),
                            name: "Five Hour Limit Remaining".into(),
                            window: "5h".into(),
                            remaining_fraction: 0.96,
                            reset_time: Some("2026-12-13T14:14:00Z".into()),
                            description: None,
                        },
                    ],
                },
                ProviderQuotaGroup {
                    name: "Claude and GPT models".into(),
                    description: None,
                    buckets: vec![ProviderQuotaBucket {
                        id: "3p-weekly".into(),
                        name: "Weekly Limit Remaining".into(),
                        window: "weekly".into(),
                        remaining_fraction: 1.0,
                        reset_time: None,
                        description: None,
                    }],
                },
            ],
        })),
        prompts: Arc::clone(&prompts),
        quota_calls: Arc::clone(&quota_calls),
    });

    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let mut terminal = Terminal::new(TestBackend::new(160, 28)).unwrap();
    let quota_calls_wait = Arc::clone(&quota_calls);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        for ch in "/usage".chars() {
            let _ = key_tx.send(Event::Key(key(KeyCode::Char(ch))));
        }
        let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(40)).await;
            if !quota_calls_wait.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(80)).await;
                break;
            }
        }
        drop(key_tx);
    });

    tokio::time::timeout(
        Duration::from_secs(3),
        run_with_engine_events(&mut terminal, App::new(), engine, key_rx),
    )
    .await
    .expect("quota load must finish without hanging")
    .expect("clean runner exit");

    assert!(
        prompts.lock().unwrap().is_empty(),
        "bare /usage on agy must NOT send prompt to LLM"
    );
    assert_eq!(
        quota_calls.lock().unwrap().as_slice(),
        &[Some("t-agy".to_string())]
    );
    let screen = render_screen(&terminal);
    assert!(
        screen.contains("Weekly 99% left (resets 2026-12-19 21:52 UTC)"),
        "{screen}"
    );
    assert!(
        screen.contains("5h 96% left (resets 2026-12-13 14:14 UTC)"),
        "{screen}"
    );
    assert!(
        screen.contains("Claude and GPT models: Weekly 100% left"),
        "{screen}"
    );
}

#[test]
fn strict_colon_vs_slash_and_agy_usage_shim_routing() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t-agy".to_string();
    app.thread_store.thread_meta.insert(
        "t-agy".to_string(),
        ThreadMeta {
            thread_id: "t-agy".to_string(),
            kind: ThreadKind::Agent,
            agent_provider: Some("agy".to_string()),
            ..ThreadMeta::default()
        },
    );

    // Non-agy provider forwards bare /usage directly to ACP
    app.thread_store.thread_meta.insert(
        "t-claude".to_string(),
        ThreadMeta {
            thread_id: "t-claude".to_string(),
            kind: ThreadKind::Agent,
            agent_provider: Some("claude".to_string()),
            ..ThreadMeta::default()
        },
    );
    app.thread_store.active_thread_id = "t-claude".to_string();
    app.submit_composer_prompt("/usage".to_string());
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPrompt { thread_id, prompt })
            if thread_id == "t-claude" && prompt == "/usage"
    ));

    // When agy itself advertises `usage` over ACP, bare /usage forwards to ACP
    app.thread_store.active_thread_id = "t-agy".to_string();
    app.thread_store.thread_commands.insert(
        "t-agy".to_string(),
        vec![AgentSlashCommand {
            name: "usage".into(),
            description: "Native usage".into(),
            arg_hint: None,
        }],
    );
    app.submit_composer_prompt("/usage".to_string());
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPrompt { thread_id, prompt })
            if thread_id == "t-agy" && prompt == "/usage"
    ));

    // Without ACP `usage`, bare /usage on agy triggers local context + FetchProviderQuota
    app.thread_store.thread_commands.remove("t-agy");
    app.submit_composer_prompt("/usage".to_string());
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::FetchProviderQuota { thread_id: Some(ref tid) }) if tid == "t-agy"
    ));

    // All bare / commands (/model, /clear, /resume, /btw, /ask) forward to ACP
    for raw in ["/model", "/clear", "/resume", "/btw hi", "/ask hi"] {
        app.thread_store
            .thread_statuses
            .insert("t-agy".to_string(), "idle".to_string());
        app.submit_composer_prompt(raw.to_string());
        assert!(
            matches!(
                app.pending_actions.pop_front(),
                Some(AppAction::SendPrompt { prompt, .. }) if prompt == raw
            ),
            "expected bare {raw} to forward to agent"
        );
        assert_eq!(app.top_modal(), None);
    }

    // All Grein commands use /:
    app.submit_composer_prompt("/:btw side question".to_string());
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));
}
