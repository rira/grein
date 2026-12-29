use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use grein_acp::AcpSpawnConfig;
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::parse_typed_id;
use super::registries::{DISPATCH_CANCELLED_PRE, DISPATCH_PRE};
use super::tests_hang_remediation_part2::{
    build_recovery_engine, insert_active_session, RecoveryTestDriver,
};
use super::{ActiveSessionHandle, SessionListenerCmd};

#[tokio::test]
async fn cancel_before_submit_prompt_dispatch_never_sends_prompt_or_invalidates_session() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RecoveryTestDriver::new());
    let engine = build_recovery_engine(temp.path(), Arc::clone(&driver), None, None);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");

    let provider = engine.runtime.driver_registry.get("rec-prov").unwrap();
    let cfg = AcpSpawnConfig::new("/bin/rec-prov", Vec::<String>::new());
    let (_, dgen, _) = provider
        .ensure_driver_with_caps(
            "default",
            &cfg,
            engine.runtime.driver_registry.next_generation_seq(),
        )
        .await
        .expect("ensure driver");

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let listener_task = tokio::spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            if let SessionListenerCmd::CancelSolicited { ack_tx } = cmd {
                let _ = ack_tx.send(false);
            }
        }
    });
    insert_active_session(
        &engine,
        &main.thread_id,
        "rec-prov",
        "default",
        "pre-dispatch-sid",
        dgen,
        cmd_tx.clone(),
    );

    let (force_abort_tx, mut force_abort_rx) = watch::channel(false);
    let (done_watch_tx, done_watch_rx) = watch::channel(false);
    let dispatch_state = Arc::new(AtomicU8::new(DISPATCH_PRE));
    let (seq, _) = engine.runtime.in_flight_turns.register_with_dispatch(
        &main.thread_id,
        force_abort_tx,
        done_watch_rx,
        Arc::clone(&dispatch_state),
    );

    let handle = ActiveSessionHandle {
        session_id: "pre-dispatch-sid".into(),
        driver_gen: dgen,
        supports_image_prompts: false,
        cmd_tx,
    };
    let svc = engine.agent_turn_service.clone();
    let tid_str = main.thread_id.clone();
    let rt_guard = Arc::clone(&engine.runtime);
    let waiter = tokio::spawn(async move {
        let _ = force_abort_rx.wait_for(|v| *v).await;
        let (_done_tx, mut done_rx) = oneshot::channel();
        let res = svc
            .cancel_before_send_turn(tid, &tid_str, leaf, &handle, &mut done_rx)
            .await;
        rt_guard.in_flight_turns.remove_if_seq(&tid_str, seq);
        let _ = done_watch_tx.send(true);
        res
    });

    timeout(Duration::from_secs(2), engine.cancel_turn(&main.thread_id))
        .await
        .expect("cancel_turn bounded")
        .expect("cancel_turn ok");
    timeout(Duration::from_secs(2), waiter)
        .await
        .expect("waiter unwind")
        .expect("join ok")
        .expect("cancel_before_send ok");

    assert_eq!(
        dispatch_state.load(Ordering::Acquire),
        DISPATCH_CANCELLED_PRE
    );
    assert!(
        driver.cancel_calls.lock().unwrap().is_empty(),
        "cancel before dispatch must not invoke provider.cancel_session"
    );
    assert!(
        driver.closed_sessions.lock().unwrap().is_empty(),
        "cancel before dispatch must not invalidate or close the session"
    );
    assert!(
        engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&main.thread_id),
        "session must stay active after clean pre-dispatch cancel"
    );

    listener_task.abort();
    engine.shutdown().await;
}

#[tokio::test]
async fn post_submit_done_rx_timeout_unblocks_missing_prompt_completed_without_killing_slow_in_flight_submit(
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RecoveryTestDriver::new());
    driver.no_prompt_completed.store(true, Ordering::SeqCst);
    let engine = build_recovery_engine(temp.path(), Arc::clone(&driver), None, None);
    engine.set_test_post_submit_done_timeout(Duration::from_millis(120));
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");

    let res = timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "missing-done"),
    )
    .await
    .expect("missing PromptCompleted must time out in Phase 2");
    assert!(res.is_err(), "missing PromptCompleted must return Err");
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Error
    );
    assert!(!engine
        .runtime
        .lock()
        .unwrap()
        .active_acp_sessions
        .contains_key(&main.thread_id));

    driver.stream_after_submit.store(true, Ordering::SeqCst);
    let started = tokio::time::Instant::now();
    let res2 = timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "noisy-missing-done"),
    )
    .await
    .expect("activity-extending missing PromptCompleted must still cap at 3x timeout");
    assert!(res2.is_err());
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "activity must extend Phase 2 deadline past 1x timeout (elapsed {:?})",
        started.elapsed()
    );

    driver.no_prompt_completed.store(false, Ordering::SeqCst);
    driver.stream_after_submit.store(false, Ordering::SeqCst);
    *driver.submit_delay.lock().unwrap() = Some(Duration::from_millis(280));
    let res3 = timeout(
        Duration::from_secs(3),
        engine.send_turn_for_thread(&main.thread_id, "slow-phase1"),
    )
    .await
    .expect("slow Phase 1 submit must complete");
    assert!(
        res3.is_ok(),
        "Phase 1 submit_prompt must not be killed by post_submit_done_timeout: {res3:?}"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn start_solicited_and_abort_solicited_timeouts_unwind_wedged_listener() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RecoveryTestDriver::new());
    let engine = build_recovery_engine(temp.path(), Arc::clone(&driver), None, None);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");

    let provider = engine.runtime.driver_registry.get("rec-prov").unwrap();
    let cfg = AcpSpawnConfig::new("/bin/rec-prov", Vec::<String>::new());
    let (_, dgen, _) = provider
        .ensure_driver_with_caps(
            "default",
            &cfg,
            engine.runtime.driver_registry.next_generation_seq(),
        )
        .await
        .expect("ensure driver");

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let wedge_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Some(cmd) = cmd_rx.recv().await {
            if let SessionListenerCmd::PrepareSolicited { reply_tx } = cmd {
                let _ = reply_tx.send(NodeId::new());
            } else {
                held.push(cmd);
            }
        }
    });
    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&tid, Some("wedged-start-sid"))
        .unwrap();
    insert_active_session(
        &engine,
        &main.thread_id,
        "rec-prov",
        "default",
        "wedged-start-sid",
        dgen,
        cmd_tx,
    );

    let res = timeout(
        Duration::from_secs(4),
        engine.send_turn_for_thread(&main.thread_id, "hello"),
    )
    .await
    .expect("StartSolicited must time out instead of hanging");
    assert!(res.is_err(), "wedged StartSolicited must return Err");
    assert!(
        !engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&main.thread_id),
        "wedged session must be invalidated on StartSolicited timeout"
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .acp_session_id,
        None
    );

    let (cmd_tx2, mut cmd_rx2) = mpsc::unbounded_channel();
    let wedge_task2 = tokio::spawn(async move {
        let mut held = Vec::new();
        let mut held_done = Vec::new();
        while let Some(cmd) = cmd_rx2.recv().await {
            match cmd {
                SessionListenerCmd::PrepareSolicited { reply_tx } => {
                    let _ = reply_tx.send(NodeId::new());
                }
                SessionListenerCmd::StartSolicited {
                    ack_tx, done_tx, ..
                } => {
                    held_done.push(done_tx);
                    let _ = ack_tx.send(());
                }
                other => held.push(other),
            }
        }
    });
    driver.hang_submit.store(true, Ordering::SeqCst);
    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&tid, Some("wedged-abort-sid"))
        .unwrap();
    insert_active_session(
        &engine,
        &main.thread_id,
        "rec-prov",
        "default",
        "wedged-abort-sid",
        dgen,
        cmd_tx2,
    );

    let eng_turn = Arc::clone(&engine);
    let tid_str = main.thread_id.clone();
    let turn_task = tokio::spawn(async move { eng_turn.send_turn_for_thread(&tid_str, "x").await });
    timeout(Duration::from_secs(2), driver.prompt_entered.notified())
        .await
        .expect("prompt entered");
    engine.set_test_cancel_grace_timeout(Duration::from_millis(50));
    timeout(Duration::from_secs(4), engine.cancel_turn(&main.thread_id))
        .await
        .expect("cancel_turn must unwind even when listener swallows CancelSolicited")
        .expect("cancel ok");
    let _ = timeout(Duration::from_secs(2), turn_task)
        .await
        .expect("turn unwind");
    assert!(
        !engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&main.thread_id),
        "wedged session must be invalidated on abort timeout"
    );

    let (cmd_tx3, _cmd_rx3) = mpsc::unbounded_channel();
    insert_active_session(
        &engine,
        &main.thread_id,
        "rec-prov",
        "default",
        "wedged-await-abort-sid",
        dgen,
        cmd_tx3.clone(),
    );
    let handle3 = ActiveSessionHandle {
        session_id: "wedged-await-abort-sid".into(),
        driver_gen: dgen,
        supports_image_prompts: false,
        cmd_tx: cmd_tx3,
    };
    let (_abort_tx3, abort_rx3) = oneshot::channel();
    let already_emitted = timeout(
        Duration::from_secs(4),
        engine
            .agent_turn_service
            .await_abort_solicited(&main.thread_id, &handle3, abort_rx3),
    )
    .await
    .expect("await_abort_solicited must time out");
    assert!(!already_emitted);
    assert!(
        !engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&main.thread_id),
        "wedged session must be invalidated on AbortSolicited timeout"
    );

    wedge_task.abort();
    wedge_task2.abort();
    engine.shutdown().await;
}
