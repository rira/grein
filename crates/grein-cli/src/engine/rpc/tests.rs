use serde_json::{json, Value};

use super::super::ports::ThreadUseCasePort;
use super::super::types::ChronoUtcClock;
use super::super::InProcessEngine;
use super::dispatch_json_rpc;

#[tokio::test]
async fn optional_string_params_reject_non_string_values_and_allow_null() {
    let temp = tempfile::tempdir().expect("tempdir");
    let engine = InProcessEngine::in_memory().expect("in-memory engine");
    let main = engine.ensure_main_thread().await.expect("ensure main");

    let invalid_cases = [
        (
            "session.send_turn",
            json!({"prompt": "hi", "thread_id": 123}),
        ),
        ("session.fork_thread", json!({"parent_node_id": 123})),
        ("session.fork_thread", json!({"source_thread_id": true})),
        ("session.get_transcript", json!({"thread_id": 123})),
        (
            "session.merge_thread",
            json!({"thread_id": main.thread_id, "target_thread_id": 123}),
        ),
        (
            "session.merge_thread",
            json!({"thread_id": main.thread_id, "target_id": false}),
        ),
        (
            "session.merge_thread",
            json!({"thread_id": main.thread_id, "summary": 456}),
        ),
        ("session.create_terminal", json!({"parent_thread_id": 123})),
        ("session.create_group", json!({"title": 123})),
        ("session.create_group", json!({"parent_thread_id": 123})),
        ("session.create_terminal", json!({"title": 123})),
        ("session.create_terminal", json!({"cwd": ["not", "str"]})),
        ("session.list_workspace_files", json!({"root": 123})),
        (
            "session.switch_thread_provider",
            json!({"thread_id": main.thread_id, "provider": 123}),
        ),
        (
            "session.switch_thread_worktree",
            json!({"thread_id": main.thread_id, "target_path": 123}),
        ),
        (
            "session.focus_workspace",
            json!({"cwd": temp.path().to_str().unwrap(), "kind": 123}),
        ),
        (
            "session.focus_workspace",
            json!({"cwd": temp.path().to_str().unwrap(), "kind": "invalid_kind"}),
        ),
    ];

    for (method, params) in invalid_cases {
        let req =
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        let resp: Value =
            serde_json::from_str(&dispatch_json_rpc(&engine, &req).await).expect("json");
        assert_eq!(
            resp["error"]["code"], -32602,
            "{method} with {params} must return -32602 InvalidParams, got: {resp}"
        );
    }

    let transcript_null = dispatch_json_rpc(
        &engine,
        r#"{"jsonrpc":"2.0","id":2,"method":"session.get_transcript","params":{"thread_id":null}}"#,
    )
    .await;
    let transcript_val: Value = serde_json::from_str(&transcript_null).expect("json");
    assert!(
        transcript_val.get("result").is_some(),
        "expected result: {transcript_val}"
    );
}

#[tokio::test]
async fn create_root_thread_preserves_optional_kind_and_agent_provider_with_profile() {
    let temp = tempfile::tempdir().expect("tempdir");
    let engine = InProcessEngine::in_memory().expect("in-memory engine");

    let term_resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            &json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "session.create_root_thread",
                "params": {
                    "title": "Term Root",
                    "cwd": temp.path().to_str().unwrap(),
                    "kind": "terminal"
                }
            })
            .to_string(),
        )
        .await,
    )
    .expect("json");
    assert!(
        term_resp.get("result").is_some(),
        "expected terminal result: {term_resp}"
    );
    let created_id = term_resp["result"]["thread_id"]
        .as_str()
        .expect("terminal thread_id")
        .to_string();
    let meta_resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            r#"{"jsonrpc":"2.0","id":100,"method":"session.thread_metadata","params":{}}"#,
        )
        .await,
    )
    .expect("json");
    let created_meta = meta_resp["result"]
        .as_array()
        .expect("meta array")
        .iter()
        .find(|entry| entry["thread_id"] == created_id)
        .expect("created terminal thread in metadata");
    assert_eq!(created_meta["kind"], "terminal");

    let bad_kind: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            r#"{"jsonrpc":"2.0","id":11,"method":"session.create_root_thread","params":{"kind":"bogus"}}"#,
        )
        .await,
    )
    .expect("json");
    assert_eq!(bad_kind["error"]["code"], -32602);

    let unknown_provider: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            &json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "session.create_root_thread",
                "params": {
                    "cwd": temp.path().to_str().unwrap(),
                    "profile_id": "default",
                    "agent_provider": "nonexistent-provider"
                }
            })
            .to_string(),
        )
        .await,
    )
    .expect("json");
    assert_eq!(
        unknown_provider["error"]["code"], -32602,
        "agent_provider must not be dropped when profile_id is also set: {unknown_provider}"
    );
}

#[test]
fn utc_rfc3339_epoch_and_known_timestamp_format_cleanly() {
    assert_eq!(
        ChronoUtcClock::format_unix_secs_rfc3339(0),
        "1970-01-01T00:00:00Z"
    );
    assert_eq!(
        ChronoUtcClock::format_unix_secs_rfc3339(1_700_000_000),
        "2023-11-14T22:13:20Z"
    );
}

#[tokio::test]
async fn side_question_rpcs_validate_params_and_close_idempotently() {
    let engine = InProcessEngine::in_memory().expect("in-memory engine");

    let invalid_cases = [
        ("session.side_question", json!({"prompt": "   "})),
        ("session.side_question", json!({"prompt": 123})),
        (
            "session.side_question",
            json!({"prompt": "hi", "context_mode": "invalid"}),
        ),
        (
            "session.side_question",
            json!({"prompt": "hi", "thread_id": 123}),
        ),
        (
            "session.close_side_question",
            json!({"acp_session_id": "   "}),
        ),
        ("session.close_side_question", json!({"acp_session_id": 42})),
    ];

    for (method, params) in invalid_cases {
        let req =
            json!({"jsonrpc": "2.0", "id": 99, "method": method, "params": params}).to_string();
        let resp: Value =
            serde_json::from_str(&dispatch_json_rpc(&engine, &req).await).expect("json");
        assert_eq!(
            resp["error"]["code"], -32602,
            "{method} with {params} must return -32602, got: {resp}"
        );
    }

    let close_resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            r#"{"jsonrpc":"2.0","id":101,"method":"session.close_side_question","params":{"acp_session_id":"missing-sid"}}"#,
        )
        .await,
    )
    .expect("json");
    assert_eq!(close_resp["result"]["closed"], true);
}

#[tokio::test]
async fn provider_quota_rpc_routes_both_aliases_and_validates_params() {
    use std::path::Path;
    use std::sync::Arc;

    use async_trait::async_trait;
    use grein_core::port::dto::{ProviderQuotaBucket, ProviderQuotaGroup, ProviderQuotaSnapshot};
    use grein_core::port::outbound::SessionRepository;
    use grein_core::storage::sqlite::SqliteStorage;

    use super::super::in_process::EngineDependencies;
    use super::super::ports::ProviderQuotaPort;
    use super::super::types::{EngineError, RegisteredAgentProvider};
    use crate::subagent_watch::NoopSubagentObserver;

    struct StubQuotaPort;

    #[async_trait]
    impl ProviderQuotaPort for StubQuotaPort {
        async fn fetch_quota(
            &self,
            provider_id: &str,
            display_name: &str,
            _executable: &str,
            _cwd: &Path,
        ) -> Result<ProviderQuotaSnapshot, EngineError> {
            Ok(ProviderQuotaSnapshot {
                provider_id: provider_id.into(),
                provider_display_name: display_name.into(),
                groups: vec![ProviderQuotaGroup {
                    name: "Claude".into(),
                    description: None,
                    buckets: vec![ProviderQuotaBucket {
                        id: "c-5h".into(),
                        name: "5h".into(),
                        window: "5h".into(),
                        remaining_fraction: 0.5,
                        reset_time: None,
                        description: None,
                    }],
                }],
            })
        }
    }

    let empty_engine = InProcessEngine::in_memory().expect("in-memory engine");
    for method in ["session.provider_quota", "provider_quota"] {
        let bad_resp: Value = serde_json::from_str(
            &dispatch_json_rpc(
                &empty_engine,
                &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {"thread_id": 123}})
                    .to_string(),
            )
            .await,
        )
        .expect("json");
        assert_eq!(bad_resp["error"]["code"], -32602);

        let null_resp: Value = serde_json::from_str(
            &dispatch_json_rpc(
                &empty_engine,
                &json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": null}).to_string(),
            )
            .await,
        )
        .expect("json");
        assert_eq!(null_resp["result"], Value::Null);
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let mut deps = EngineDependencies::for_storage(
        storage as Arc<dyn SessionRepository>,
        temp.path().to_path_buf(),
        None,
    );
    deps.providers = vec![RegisteredAgentProvider {
        id: "agy".into(),
        plugin_id: "agent.agy".into(),
        display_name: "Antigravity (agy)".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/true".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(grein_acp::StdioAgentDriverFactory::new()),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: Some(Arc::new(StubQuotaPort)),
    }];
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            r#"{"jsonrpc":"2.0","id":3,"method":"session.provider_quota","params":{}}"#,
        )
        .await,
    )
    .expect("json");
    assert_eq!(resp["result"]["provider_id"], "agy");
    assert_eq!(
        resp["result"]["groups"][0]["buckets"][0]["remaining_fraction"],
        0.5
    );
}

#[tokio::test]
async fn dismiss_subagent_and_dismiss_terminal_subagents_rpc_routes() {
    use crate::engine::{AgentTurnPort, EngineDependencies};
    use crate::subagent_watch::{SubagentObserverPort, SubagentWatcher};
    use grein_core::port::dto::{SubagentSnapshot, SubagentStatus};
    use grein_core::storage::sqlite::SqliteStorage;
    use std::sync::Arc;

    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let watcher = SubagentWatcher::unattached(temp.path().join("brain"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");

    let snap = |id: &str| SubagentSnapshot {
        id: id.into(),
        role: id.into(),
        agent_type: "research".into(),
        model: None,
        activity: Some("running".into()),
        status: SubagentStatus::Running,
        started_at_ms: 1000,
        completed_at_ms: None,
    };
    watcher.register_subagent(&main.thread_id, snap("sa-run"));
    watcher.register_subagent(&main.thread_id, snap("sa-done"));
    watcher.mark_terminal(
        &main.thread_id,
        "sa-done",
        SubagentStatus::Completed,
        Some("done".into()),
    );
    watcher.register_subagent(&main.thread_id, snap("sa-fail"));
    watcher.mark_terminal(
        &main.thread_id,
        "sa-fail",
        SubagentStatus::Failed,
        Some("err".into()),
    );

    for method in ["session.dismiss_subagent", "dismiss_subagent"] {
        let bad: Value = serde_json::from_str(
            &dispatch_json_rpc(
                &engine,
                &json!({"jsonrpc":"2.0","id":1,"method":method,"params":{"thread_id":"","subagent_id":"sa-done"}}).to_string(),
            )
            .await,
        )
        .expect("json");
        assert_eq!(bad["error"]["code"], -32602);
    }

    let running_resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            &json!({"jsonrpc":"2.0","id":2,"method":"session.dismiss_subagent","params":{"thread_id":main.thread_id,"subagent_id":"sa-run"}}).to_string(),
        )
        .await,
    )
    .expect("json");
    assert_eq!(running_resp["result"]["dismissed"], Value::Bool(false));

    let done_resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            &json!({"jsonrpc":"2.0","id":3,"method":"dismiss_subagent","params":{"thread_id":main.thread_id,"subagent_id":"sa-done"}}).to_string(),
        )
        .await,
    )
    .expect("json");
    assert_eq!(done_resp["result"]["dismissed"], Value::Bool(true));

    let bad_term: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            &json!({"jsonrpc":"2.0","id":4,"method":"session.dismiss_terminal_subagents","params":{"thread_id":" "}}).to_string(),
        )
        .await,
    )
    .expect("json");
    assert_eq!(bad_term["error"]["code"], -32602);

    let term_resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            &engine,
            &json!({"jsonrpc":"2.0","id":5,"method":"dismiss_terminal_subagents","params":{"thread_id":main.thread_id}}).to_string(),
        )
        .await,
    )
    .expect("json");
    assert_eq!(term_resp["result"]["dismissed_count"], json!(1));
    assert_eq!(
        engine
            .list_subagents()
            .await
            .expect("list")
            .get(&main.thread_id)
            .map(|v| v.len()),
        Some(1)
    );
}
