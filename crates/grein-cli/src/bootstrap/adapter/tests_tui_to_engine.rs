use std::time::Duration;

use crate::engine::{
    AgentSessionPort, AgentTurnPort, AutocompleteContextPort, EngineError, EngineEvent,
    EngineEventPort, PermissionDecisionPayload, ProfileUseCasePort, ServerInfoPort,
    SessionSnapshot, ShellCommandResult, ShellUseCasePort, TerminalPtyUseCasePort, ThreadSummary,
    ThreadUseCasePort, TranscriptEntry, TurnDispatchResult, WorktreeUseCasePort,
};
use grein_core::port::dto::EngineStreamEvent;
use grein_tui::engine_port::{TuiEngineEvent, TuiEnginePort};
use tokio::sync::{mpsc, Mutex};

use super::EngineClientPort;

struct StreamOnlyEngine(Mutex<Option<mpsc::Receiver<EngineStreamEvent>>>);
#[async_trait::async_trait]
impl ThreadUseCasePort for StreamOnlyEngine {
    async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn fork_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn fork_thread_with_title(
        &self,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn create_root_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn rename_thread(&self, _: &str, _: &str) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
        Ok(Vec::new())
    }
    async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
        Ok(Vec::new())
    }
    async fn get_thread_transcript(&self, _: &str) -> Result<Vec<TranscriptEntry>, EngineError> {
        Ok(Vec::new())
    }
    async fn merge_thread(&self, _: &str) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn merge_thread_with_summary(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> {
        unreachable!()
    }
}
#[async_trait::async_trait]
impl AgentTurnPort for StreamOnlyEngine {
    async fn send_turn(&self, _: &str) -> Result<TurnDispatchResult, EngineError> {
        unreachable!()
    }
    async fn send_turn_for_thread(
        &self,
        _: &str,
        _: &str,
    ) -> Result<TurnDispatchResult, EngineError> {
        unreachable!()
    }
    async fn resolve_permission(
        &self,
        _: PermissionDecisionPayload,
    ) -> Result<EngineEvent, EngineError> {
        unreachable!()
    }
    async fn cancel_turn(&self, _: &str) -> Result<(), EngineError> {
        Ok(())
    }
}
#[async_trait::async_trait]
impl ShellUseCasePort for StreamOnlyEngine {
    async fn run_shell_command(&self, _: &str, _: &str) -> Result<ShellCommandResult, EngineError> {
        unreachable!()
    }
}
impl ProfileUseCasePort for StreamOnlyEngine {}
impl ServerInfoPort for StreamOnlyEngine {}
impl AgentSessionPort for StreamOnlyEngine {}
impl TerminalPtyUseCasePort for StreamOnlyEngine {}
impl WorktreeUseCasePort for StreamOnlyEngine {}
impl crate::engine::RaceUseCasePort for StreamOnlyEngine {}
impl crate::engine::ReviewInboxPort for StreamOnlyEngine {}
impl crate::engine::SnapshotUseCasePort for StreamOnlyEngine {}
impl AutocompleteContextPort for StreamOnlyEngine {}
#[async_trait::async_trait]
impl EngineEventPort for StreamOnlyEngine {
    async fn ping(&self) -> Result<(), EngineError> {
        Ok(())
    }
    async fn subscribe_events(
        &self,
    ) -> Result<Option<mpsc::Receiver<EngineStreamEvent>>, EngineError> {
        Ok(self.0.lock().await.take())
    }
}

#[tokio::test]
async fn subscribe_events_forwards_reconnect_and_emits_disconnect_on_unexpected_close() {
    let (tx, rx) = mpsc::channel(64);
    let port = EngineClientPort::new(StreamOnlyEngine(Mutex::new(Some(rx))));
    let mut sub_rx = port.subscribe_events().await.expect("subscribe");
    tx.try_send(EngineStreamEvent::DaemonDisconnected {
        reason: "restarting".into(),
    })
    .unwrap();
    tx.try_send(EngineStreamEvent::DaemonReconnected).unwrap();
    assert!(
        matches!(tokio::time::timeout(Duration::from_millis(150), sub_rx.recv()).await.unwrap().unwrap(), TuiEngineEvent::DaemonDisconnected { reason } if reason == "restarting")
    );
    assert!(matches!(
        tokio::time::timeout(Duration::from_millis(150), sub_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        TuiEngineEvent::DaemonReconnected
    ));
    drop(tx);
    let ev3 = tokio::time::timeout(Duration::from_millis(150), sub_rx.recv())
        .await
        .expect("timeout")
        .expect("disconnect");
    assert!(
        matches!(ev3, TuiEngineEvent::DaemonDisconnected { reason } if reason == "event stream closed")
    );
}

#[tokio::test]
async fn subagent_list_and_transcript_map_unsupported_and_forward_results() {
    use grein_core::port::dto::{
        SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
        SubagentTranscriptSnapshot,
    };
    use std::collections::HashMap;

    struct SubagentStubEngine {
        unsupported: bool,
    }
    #[async_trait::async_trait]
    impl ThreadUseCasePort for SubagentStubEngine {
        async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn fork_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn fork_thread_with_title(
            &self,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn create_root_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn rename_thread(&self, _: &str, _: &str) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
            Ok(Vec::new())
        }
        async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
            Ok(Vec::new())
        }
        async fn get_thread_transcript(
            &self,
            _: &str,
        ) -> Result<Vec<TranscriptEntry>, EngineError> {
            Ok(Vec::new())
        }
        async fn merge_thread(&self, _: &str) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn merge_thread_with_summary(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> {
            unreachable!()
        }
    }
    #[async_trait::async_trait]
    impl AgentTurnPort for SubagentStubEngine {
        async fn send_turn(&self, _: &str) -> Result<TurnDispatchResult, EngineError> {
            unreachable!()
        }
        async fn send_turn_for_thread(
            &self,
            _: &str,
            _: &str,
        ) -> Result<TurnDispatchResult, EngineError> {
            unreachable!()
        }
        async fn resolve_permission(
            &self,
            _: PermissionDecisionPayload,
        ) -> Result<EngineEvent, EngineError> {
            unreachable!()
        }
        async fn cancel_turn(&self, _: &str) -> Result<(), EngineError> {
            Ok(())
        }
        async fn list_subagents(
            &self,
        ) -> Result<HashMap<String, Vec<SubagentSnapshot>>, EngineError> {
            if self.unsupported {
                return Err(EngineError::Protocol(
                    "method not found: session.list_subagents (-32601)".into(),
                ));
            }
            Ok(HashMap::from([(
                "t-1".to_string(),
                vec![SubagentSnapshot {
                    id: "sa-1".into(),
                    role: "Worker".into(),
                    agent_type: "research".into(),
                    model: None,
                    activity: Some("done".into()),
                    status: SubagentStatus::Completed,
                    started_at_ms: 100,
                    completed_at_ms: None,
                }],
            )]))
        }
        async fn subagent_transcript(
            &self,
            thread_id: &str,
            subagent_id: &str,
        ) -> Result<Option<SubagentTranscriptSnapshot>, EngineError> {
            if self.unsupported {
                return Err(EngineError::Protocol(
                    "method not found: session.subagent_transcript (-32601)".into(),
                ));
            }
            Ok(Some(SubagentTranscriptSnapshot {
                thread_id: thread_id.into(),
                subagent_id: subagent_id.into(),
                role: "Worker".into(),
                agent_type: "research".into(),
                model: None,
                status: SubagentStatus::Completed,
                started_at_ms: 100,
                completed_at_ms: None,
                activity: Some("done".into()),
                has_rich_log: false,
                seq: 0,
                entries: vec![SubagentTranscriptEntry {
                    kind: SubagentTranscriptEntryKind::Status,
                    title: "Status: completed".into(),
                    detail: Some("status: completed".into()),
                    timestamp_ms: Some(100),
                }],
                truncated: false,
            }))
        }
        async fn dismiss_subagent(&self, _: &str, subagent_id: &str) -> Result<bool, EngineError> {
            if self.unsupported {
                return Err(EngineError::Protocol(
                    "method not found: session.dismiss_subagent (-32601)".into(),
                ));
            }
            Ok(subagent_id == "sa-1")
        }
        async fn dismiss_terminal_subagents(&self, _: &str) -> Result<usize, EngineError> {
            if self.unsupported {
                return Err(EngineError::Protocol(
                    "method not found: session.dismiss_terminal_subagents (-32601)".into(),
                ));
            }
            Ok(2)
        }
    }
    #[async_trait::async_trait]
    impl ShellUseCasePort for SubagentStubEngine {
        async fn run_shell_command(
            &self,
            _: &str,
            _: &str,
        ) -> Result<ShellCommandResult, EngineError> {
            unreachable!()
        }
    }
    impl ProfileUseCasePort for SubagentStubEngine {}
    impl ServerInfoPort for SubagentStubEngine {}
    impl AgentSessionPort for SubagentStubEngine {}
    impl TerminalPtyUseCasePort for SubagentStubEngine {}
    impl WorktreeUseCasePort for SubagentStubEngine {}
    impl crate::engine::RaceUseCasePort for SubagentStubEngine {}
    impl crate::engine::ReviewInboxPort for SubagentStubEngine {}
    impl crate::engine::SnapshotUseCasePort for SubagentStubEngine {}
    impl AutocompleteContextPort for SubagentStubEngine {}
    #[async_trait::async_trait]
    impl EngineEventPort for SubagentStubEngine {
        async fn ping(&self) -> Result<(), EngineError> {
            Ok(())
        }
    }

    let outdated = EngineClientPort::new(SubagentStubEngine { unsupported: true });
    assert!(outdated
        .list_subagents()
        .await
        .expect("unsupported -> empty")
        .is_empty());
    assert_eq!(
        outdated
            .subagent_transcript("t-1", "sa-1")
            .await
            .expect("unsupported -> None"),
        None
    );
    assert!(!outdated
        .dismiss_subagent("t-1", "sa-1")
        .await
        .expect("unsupported -> false"));
    assert_eq!(
        outdated
            .dismiss_terminal_subagents("t-1")
            .await
            .expect("unsupported -> 0"),
        0
    );

    let live = EngineClientPort::new(SubagentStubEngine { unsupported: false });
    let list = live.list_subagents().await.expect("list_subagents");
    assert_eq!(list.get("t-1").map(Vec::len), Some(1));
    let tx = live
        .subagent_transcript("t-1", "sa-1")
        .await
        .expect("subagent_transcript")
        .expect("some");
    assert_eq!(tx.subagent_id, "sa-1");
    assert!(live
        .dismiss_subagent("t-1", "sa-1")
        .await
        .expect("dismiss_subagent"));
    assert!(!live
        .dismiss_subagent("t-1", "sa-running")
        .await
        .expect("dismiss_subagent false"));
    assert_eq!(
        live.dismiss_terminal_subagents("t-1")
            .await
            .expect("dismiss_terminal_subagents"),
        2
    );
}
