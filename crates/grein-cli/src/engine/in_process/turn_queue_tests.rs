use super::*;

fn dummy_turn(id: &str, steer: bool) -> QueuedTurn {
    QueuedTurn {
        queue_id: id.to_string(),
        prompt: format!("p-{id}"),
        attachments: Vec::new(),
        created_at_ms: 1,
        steer,
    }
}

#[tokio::test]
async fn direct_active_blocks_immediate_enqueue_and_steer_and_worker_gen_rejects_stale() {
    let reg = TurnQueueRegistry::default();
    reg.increment_direct_active("t1");
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued {
            spawn_drain: Some(1),
            ..
        }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("q2", true)).unwrap(),
        SteerPlan::Queued {
            spawn_drain: None,
            cancel_prev_paused: Some(false),
            ..
        }
    ));

    let stale_handle = tokio::spawn(async {}).abort_handle();
    let fresh_handle = tokio::spawn(async {}).abort_handle();
    reg.register_worker_abort("t1", 999, stale_handle);
    assert!(reg
        .lock_queues()
        .unwrap()
        .get("t1")
        .unwrap()
        .worker_abort
        .is_none());
    reg.register_worker_abort("t1", 1, fresh_handle);
    assert!(reg
        .lock_queues()
        .unwrap()
        .get("t1")
        .unwrap()
        .worker_abort
        .is_some());

    reg.clear_worker_running("t1", 999);
    assert!(reg.lock_queues().unwrap().get("t1").unwrap().worker_running);
    assert!(matches!(
        reg.pop_next_runnable("t1", 999),
        PopOutcome::Stop { event: None }
    ));
    assert!(reg.lock_queues().unwrap().get("t1").unwrap().worker_running);

    reg.finish_steer_cancel("t1");
    assert!(matches!(
        reg.pop_next_runnable("t1", 1),
        PopOutcome::Run { item, .. } if item.queue_id == "q2"
    ));
}
