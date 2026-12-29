use crate::app::{App, AppAction};
use crate::engine_port::TuiEngineEvent;
use crate::runner::engine_events::{self, apply_engine_event};
use crate::TuiEnginePort;

#[test]
fn provider_switched_and_agent_options_error_bound_retries_and_clear_state() {
    use crate::app::ThreadItem;
    use crate::engine_port::AgentSlashCommand;
    use crate::runner::dispatch::RunnerLocalEvent;
    use crate::runner::dispatch_loop::{RunnerDispatchState, MAX_AGENT_OPTIONS_RETRIES};
    use crate::runner::local_events::process_runner_local_event;
    use crate::runner::maybe_queue_active_agent_options;
    use tokio::sync::mpsc;

    let mut app = App::new();
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.threads.push(ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    let mut state = RunnerDispatchState::default();
    let (_ev_tx, mut ev_rx) = mpsc::unbounded_channel();

    state.requested_agent_options.insert("t-1".to_string());
    app.thread_store.thread_commands.insert(
        "t-1".to_string(),
        vec![AgentSlashCommand {
            name: "agy-skill".to_string(),
            description: "[skill] Agy".to_string(),
            arg_hint: None,
        }],
    );

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::ProviderSwitched {
            thread_id: "t-1".to_string(),
            provider: "claude".to_string(),
        },
        &mut ev_rx,
        &mut state,
    );
    assert!(!state.requested_agent_options.contains("t-1"));
    assert!(!state.agent_options_retries.contains_key("t-1"));
    assert!(!app.thread_store.thread_commands.contains_key("t-1"));

    for attempt in 1..=MAX_AGENT_OPTIONS_RETRIES {
        maybe_queue_active_agent_options(&mut app, &mut state);
        assert_eq!(
            app.pending_actions.pop_back(),
            Some(AppAction::FetchAgentOptions {
                thread_id: "t-1".to_string(),
            }),
            "expected attempt {attempt} to queue"
        );
        process_runner_local_event(
            &mut app,
            RunnerLocalEvent::AgentOptionsFetchFailed {
                thread_id: "t-1".to_string(),
            },
            &mut ev_rx,
            &mut state,
        );
        assert!(!state.requested_agent_options.contains("t-1"));
        assert!(state
            .agent_options_retries
            .get("t-1")
            .is_some_and(|&(n, t)| n == attempt && t > std::time::Instant::now()));

        maybe_queue_active_agent_options(&mut app, &mut state);
        assert!(
            app.pending_actions.is_empty(),
            "attempt {attempt} must respect backoff cooldown"
        );

        state.agent_options_retries.get_mut("t-1").unwrap().1 =
            std::time::Instant::now() - std::time::Duration::from_secs(1);
    }

    maybe_queue_active_agent_options(&mut app, &mut state);
    assert!(app.pending_actions.is_empty());

    process_runner_local_event(
        &mut app,
        RunnerLocalEvent::ProviderSwitched {
            thread_id: "t-1".to_string(),
            provider: "agy".to_string(),
        },
        &mut ev_rx,
        &mut state,
    );
    maybe_queue_active_agent_options(&mut app, &mut state);
    assert_eq!(
        app.pending_actions.pop_back(),
        Some(AppAction::FetchAgentOptions {
            thread_id: "t-1".to_string(),
        })
    );
}

#[tokio::test]
async fn drain_pending_actions_sa1_sa2_sa1_assigns_nonzero_dispatch_ids() {
    use std::sync::Arc;
    use tokio::sync::mpsc;

    use crate::app::ThreadItem;
    use crate::engine_port::SubagentTranscriptSnapshot;
    use crate::runner::dispatch::RunnerLocalEvent;
    use crate::runner::dispatch_loop::{
        drain_pending_actions, RunnerDispatchPorts, RunnerDispatchState,
    };

    struct StubEngine;
    #[async_trait::async_trait]
    impl TuiEnginePort for StubEngine {
        async fn hydrate_session(&self) -> std::io::Result<crate::engine_port::HydratedSession> {
            unimplemented!()
        }
        async fn send_turn(&self, _: &str, _: &str) -> std::io::Result<()> {
            unimplemented!()
        }
        async fn fork_thread(&self, _: &str, _: &str) -> std::io::Result<String> {
            unimplemented!()
        }
        async fn merge_thread(&self, _: &str, _: &str) -> std::io::Result<()> {
            unimplemented!()
        }
        async fn resolve_permission(&self, _: &str, _: bool) -> std::io::Result<()> {
            unimplemented!()
        }
        async fn subscribe_events(
            &self,
        ) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
        async fn subagent_transcript(
            &self,
            thread_id: &str,
            subagent_id: &str,
        ) -> std::io::Result<Option<SubagentTranscriptSnapshot>> {
            Ok(Some(SubagentTranscriptSnapshot {
                thread_id: thread_id.to_string(),
                subagent_id: subagent_id.to_string(),
                role: "Worker".to_string(),
                agent_type: "research".to_string(),
                model: None,
                status: crate::engine_port::SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
                activity: None,
                has_rich_log: true,
                seq: 0,
                entries: Vec::new(),
                truncated: false,
            }))
        }
    }

    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Agent".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };

    app.inspect_subagent("a1", "sa-1");
    app.inspect_subagent("a1", "sa-2");
    app.inspect_subagent("a1", "sa-1");

    let (local_ev_tx, mut local_ev_rx) = mpsc::unbounded_channel();
    let (err_tx, _err_rx) = mpsc::unbounded_channel();
    let (pty_write_tx, _pty_rx) = mpsc::channel(16);
    let ports = RunnerDispatchPorts {
        engine: Arc::new(StubEngine),
        preferences: Arc::clone(&app.services.preferences),
        local_ev_tx,
        err_tx,
        pty_write_tx,
        mouse_capture: None,
    };
    let mut dispatch_state = RunnerDispatchState::default();
    drain_pending_actions(&mut app, &ports, &mut dispatch_state);

    let mut ids = Vec::new();
    for _ in 0..2 {
        let ev = tokio::time::timeout(std::time::Duration::from_secs(1), local_ev_rx.recv())
            .await
            .expect("transcript loaded")
            .expect("open");
        if let RunnerLocalEvent::SubagentTranscriptLoaded {
            subagent_id,
            dispatch_id,
            ..
        } = ev
        {
            assert!(
                dispatch_id > 0,
                "dispatch_id must never be 0 for {subagent_id}"
            );
            ids.push((subagent_id, dispatch_id));
        }
    }
    assert_eq!(ids.len(), 2);
}

#[test]
fn apply_user_turn_started_prunes_terminal_subagents_while_preserving_running() {
    use crate::app::{ThreadItem, ThreadStore};
    use crate::engine_port::{SubagentSnapshot, SubagentStatus};

    let sa = |id: &str, status: SubagentStatus| SubagentSnapshot {
        id: id.to_string(),
        role: id.to_string(),
        agent_type: "research".to_string(),
        model: None,
        activity: None,
        status,
        started_at_ms: 10,
        completed_at_ms: (status != SubagentStatus::Running).then_some(20),
    };
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Agent 1".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![
            sa("sa-run", SubagentStatus::Running),
            sa("sa-done", SubagentStatus::Completed),
        ],
    );
    app.inspect_subagent("a1", "sa-done");

    engine_events::apply_user_turn_started(
        &mut app,
        "a1".to_string(),
        None,
        "u1".to_string(),
        "next".to_string(),
        0,
        true,
    );
    assert_eq!(app.interaction.inspected_subagent, None);
    let ids = |a: &App| -> Vec<String> {
        a.thread_store
            .thread_subagents
            .get("a1")
            .into_iter()
            .flatten()
            .map(|s| s.id.clone())
            .collect()
    };
    assert_eq!(ids(&app), vec!["sa-run"]);

    app.thread_store
        .thread_subagents
        .get_mut("a1")
        .unwrap()
        .push(sa("sa-fail", SubagentStatus::Failed));
    engine_events::apply_user_turn_started(
        &mut app,
        "a1".to_string(),
        None,
        "u1".to_string(),
        "next".to_string(),
        0,
        false,
    );
    assert_eq!(ids(&app), vec!["sa-run"]);
}

struct StubDismissEngine {
    one: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    all: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    fail: bool,
    listed: std::collections::HashMap<String, Vec<crate::engine_port::SubagentSnapshot>>,
}

#[async_trait::async_trait]
impl TuiEnginePort for StubDismissEngine {
    async fn hydrate_session(&self) -> std::io::Result<crate::engine_port::HydratedSession> {
        unimplemented!()
    }
    async fn send_turn(&self, _: &str, _: &str) -> std::io::Result<()> {
        unimplemented!()
    }
    async fn fork_thread(&self, _: &str, _: &str) -> std::io::Result<String> {
        unimplemented!()
    }
    async fn merge_thread(&self, _: &str, _: &str) -> std::io::Result<()> {
        unimplemented!()
    }
    async fn resolve_permission(&self, _: &str, _: bool) -> std::io::Result<()> {
        unimplemented!()
    }
    async fn subscribe_events(
        &self,
    ) -> std::io::Result<tokio::sync::mpsc::UnboundedReceiver<TuiEngineEvent>> {
        Ok(tokio::sync::mpsc::unbounded_channel().1)
    }
    async fn list_subagents(
        &self,
    ) -> std::io::Result<std::collections::HashMap<String, Vec<crate::engine_port::SubagentSnapshot>>>
    {
        Ok(self.listed.clone())
    }
    async fn dismiss_subagent(&self, t: &str, s: &str) -> std::io::Result<bool> {
        self.one.lock().unwrap().push((t.into(), s.into()));
        if self.fail {
            Err(std::io::Error::other("dismiss rejected"))
        } else {
            Ok(true)
        }
    }
    async fn dismiss_terminal_subagents(&self, t: &str) -> std::io::Result<usize> {
        self.all.lock().unwrap().push(t.into());
        if self.fail {
            Err(std::io::Error::other("dismiss all rejected"))
        } else {
            Ok(1)
        }
    }
}

async fn run_dismiss_actions(
    fail: bool,
    listed: std::collections::HashMap<String, Vec<crate::engine_port::SubagentSnapshot>>,
    actions: Vec<AppAction>,
) -> (
    Vec<(String, String)>,
    Vec<String>,
    tokio::sync::mpsc::UnboundedReceiver<crate::runner::dispatch::RunnerLocalEvent>,
) {
    use std::sync::{Arc, Mutex};
    let (one, all) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    );
    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubDismissEngine {
        one: Arc::clone(&one),
        all: Arc::clone(&all),
        fail,
        listed,
    });
    let mut app = App::default();
    app.pending_actions.extend(actions);
    let ((local_ev_tx, local_ev_rx), (err_tx, _), (pty_write_tx, _)) = (
        tokio::sync::mpsc::unbounded_channel(),
        tokio::sync::mpsc::unbounded_channel(),
        tokio::sync::mpsc::channel(16),
    );
    let ports = crate::runner::dispatch_loop::RunnerDispatchPorts {
        engine,
        preferences: Arc::clone(&app.services.preferences),
        local_ev_tx,
        err_tx,
        pty_write_tx,
        mouse_capture: None,
    };
    let mut state = crate::runner::dispatch_loop::RunnerDispatchState::default();
    crate::runner::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let one_res = one.lock().unwrap().clone();
    let all_res = all.lock().unwrap().clone();
    (one_res, all_res, local_ev_rx)
}

#[tokio::test]
async fn dispatch_dismiss_subagent_actions_invoke_engine_port() {
    let (one, all, _) = run_dismiss_actions(
        false,
        Default::default(),
        vec![
            AppAction::DismissSubagent {
                thread_id: "t1".into(),
                subagent_id: "sa-1".into(),
            },
            AppAction::DismissTerminalSubagents {
                thread_id: "t2".into(),
            },
        ],
    )
    .await;
    assert_eq!(one.as_slice(), &[("t1".to_string(), "sa-1".to_string())]);
    assert_eq!(all.as_slice(), &["t2".to_string()]);
}

#[tokio::test]
async fn dismiss_subagent_error_emits_notice_and_resyncs_subagents() {
    use crate::engine_port::{SubagentSnapshot, SubagentStatus};
    use crate::runner::dispatch::RunnerLocalEvent;
    let mut listed = std::collections::HashMap::new();
    listed.insert(
        "t1".to_string(),
        vec![SubagentSnapshot {
            id: "sa-1".into(),
            role: "R".into(),
            agent_type: "research".into(),
            model: None,
            activity: None,
            status: SubagentStatus::Completed,
            started_at_ms: 1,
            completed_at_ms: Some(2),
        }],
    );
    let (_, _, mut rx) = run_dismiss_actions(
        true,
        listed,
        vec![AppAction::DismissSubagent {
            thread_id: "t1".into(),
            subagent_id: "sa-1".into(),
        }],
    )
    .await;
    let ev1 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let ev2 = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(ev1, RunnerLocalEvent::StatusNotice(ref m) if m.contains("Could not dismiss subagent"))
    );
    assert!(
        matches!(ev2, RunnerLocalEvent::SubagentsListed { ref subagents } if subagents.contains_key("t1"))
    );
}

#[test]
fn subagent_removed_clears_watermark_and_expanded_groups_when_only_running_remains() {
    use crate::engine_port::{SubagentSnapshot, SubagentStatus};
    let sa = |id: &str, status: SubagentStatus| SubagentSnapshot {
        id: id.into(),
        role: id.into(),
        agent_type: "research".into(),
        model: None,
        activity: None,
        status,
        started_at_ms: 10,
        completed_at_ms: None,
    };
    let mut app = App::default();
    app.thread_store.thread_subagents.insert(
        "a1".into(),
        vec![
            sa("sa-run", SubagentStatus::Running),
            sa("sa-done", SubagentStatus::Completed),
        ],
    );
    app.interaction.expanded_subagent_groups.insert("a1".into());
    app.interaction.subagent_fetch_watermark = Some((("a1".into(), "sa-done".into()), 1, 1));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentRemoved {
            thread_id: "a1".into(),
            subagent_id: "sa-done".into(),
        },
    );
    assert_eq!(app.interaction.subagent_fetch_watermark, None);
    assert!(!app.interaction.expanded_subagent_groups.contains("a1"));
    assert_eq!(
        app.thread_store.thread_subagents.get("a1").map(Vec::len),
        Some(1)
    );
}

#[test]
fn terminal_turn_events_unconditionally_cancel_unfinished_tools() {
    use crate::app::ThreadItem;
    use crate::transcript::TranscriptBlock;

    for (label, event) in [
        (
            "turn_completed",
            TuiEngineEvent::TurnCompleted {
                thread_id: "a1".to_string(),
                billed_tokens: None,
            },
        ),
        (
            "status_idle",
            TuiEngineEvent::ThreadStatusChanged {
                thread_id: "a1".to_string(),
                status: "idle".to_string(),
            },
        ),
        (
            "status_error",
            TuiEngineEvent::ThreadStatusChanged {
                thread_id: "a1".to_string(),
                status: "error".to_string(),
            },
        ),
        (
            "thread_error",
            TuiEngineEvent::ThreadError {
                thread_id: "a1".to_string(),
                message: "boom".to_string(),
            },
        ),
    ] {
        let mut app = App::default();
        app.thread_store.active_thread_id = "a1".to_string();
        app.thread_store.threads.push(ThreadItem {
            id: "a1".to_string(),
            title: "Agent One".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        });
        app.thread_store
            .thread_statuses
            .insert("a1".to_string(), "executing".to_string());
        apply_engine_event(
            &mut app,
            TuiEngineEvent::UserTurnStarted {
                thread_id: "a1".to_string(),
                queue_id: None,
                user_node_id: "u1".to_string(),
                content: "run".to_string(),
                attachment_count: 0,
            },
        );
        apply_engine_event(
            &mut app,
            TuiEngineEvent::ToolInvoked {
                thread_id: "a1".to_string(),
                tool_name: "shell".to_string(),
                tool_call_id: Some("tc-1".to_string()),
                summary: Some("ls".to_string()),
                started_at_ms: Some(10),
            },
        );
        assert!(!app.thread_store.cancelling_threads.contains_key("a1"));

        apply_engine_event(&mut app, event);

        let blocks = &app.thread_store.thread_blocks["a1"].blocks;
        assert!(
            blocks.iter().any(|b| matches!(
                b,
                TranscriptBlock::ToolCall {
                    completed: true,
                    collapsed: true,
                    live_status: Some(status),
                    ..
                } if status == "cancelled"
            )),
            "{label} must finalize unfinished tool calls"
        );
    }
}

#[test]
fn apply_user_turn_started_bound_local_sets_connecting_from_idle_error_or_absent_and_records_start()
{
    use crate::transcript::UserTurnStatus;

    for initial_status in [None, Some("idle"), Some("error"), Some("streaming")] {
        let mut app = App::default();
        app.thread_store.active_thread_id = "a1".to_string();
        if let Some(st) = initial_status {
            app.thread_store
                .thread_statuses
                .insert("a1".to_string(), st.to_string());
        }
        app.thread_store
            .thread_blocks
            .entry("a1".to_string())
            .or_default()
            .push_user_with_status("hello".to_string(), None, UserTurnStatus::Active);

        engine_events::apply_user_turn_started(
            &mut app,
            "a1".to_string(),
            None,
            "u-local".to_string(),
            "hello".to_string(),
            0,
            true,
        );

        let expected = match initial_status {
            Some("streaming") => "streaming",
            _ => "connecting",
        };
        assert_eq!(
            app.thread_store
                .thread_statuses
                .get("a1")
                .map(String::as_str),
            Some(expected),
            "initial_status={initial_status:?}"
        );
        assert!(
            app.thread_store.thread_turn_started_ms.contains_key("a1"),
            "initial_status={initial_status:?} must record turn start ms"
        );
    }
}
