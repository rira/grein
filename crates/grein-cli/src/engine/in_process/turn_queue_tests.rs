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

#[test]
fn steer_ahead_of_queued_items_restores_unpaused_and_drains_all() {
    let reg = TurnQueueRegistry::default();
    let EnqueuePlan::StartImmediately { worker_gen, .. } =
        reg.enqueue("t1", dummy_turn("t0", false)).unwrap()
    else {
        panic!("expected StartImmediately");
    };
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued {
            spawn_drain: None,
            ..
        }
    ));
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q2", false)).unwrap(),
        EnqueuePlan::Queued {
            spawn_drain: None,
            ..
        }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued {
            spawn_drain: None,
            cancel_prev_paused: Some(false),
            ..
        }
    ));
    assert!(reg.lock_queues().unwrap().get("t1").unwrap().paused);
    reg.finish_steer_cancel("t1");

    match reg.pop_next_runnable("t1", worker_gen) {
        PopOutcome::Run {
            item,
            event: EngineStreamEvent::TurnQueueUpdated { queued, paused, .. },
        } => {
            assert_eq!(item.queue_id, "s1");
            assert!(!paused);
            assert_eq!(
                queued
                    .iter()
                    .map(|q| q.queue_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["q1", "q2"]
            );
        }
        _ => panic!("expected s1 to run and unpause remaining queue"),
    }
    assert!(matches!(
        reg.pop_next_runnable("t1", worker_gen),
        PopOutcome::Run { item, .. } if item.queue_id == "q1"
    ));
    assert!(matches!(
        reg.pop_next_runnable("t1", worker_gen),
        PopOutcome::Run { item, .. } if item.queue_id == "q2"
    ));
    assert!(matches!(
        reg.pop_next_runnable("t1", worker_gen),
        PopOutcome::Stop { event: None }
    ));
}

#[test]
fn consecutive_steers_ahead_of_queued_items_restore_unpaused_on_last_steer() {
    let reg = TurnQueueRegistry::default();
    let EnqueuePlan::StartImmediately { worker_gen, .. } =
        reg.enqueue("t1", dummy_turn("t0", false)).unwrap()
    else {
        panic!("expected StartImmediately");
    };
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s2", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    reg.finish_steer_cancel("t1");
    reg.finish_steer_cancel("t1");

    match reg.pop_next_runnable("t1", worker_gen) {
        PopOutcome::Run {
            item,
            event: EngineStreamEvent::TurnQueueUpdated { paused, .. },
        } => {
            assert_eq!(item.queue_id, "s1");
            assert!(paused);
        }
        _ => panic!("expected s1 to keep queue paused while s2 remains"),
    }
    match reg.pop_next_runnable("t1", worker_gen) {
        PopOutcome::Run {
            item,
            event: EngineStreamEvent::TurnQueueUpdated { paused, .. },
        } => {
            assert_eq!(item.queue_id, "s2");
            assert!(!paused);
        }
        _ => panic!("expected s2 to restore unpaused state for q1"),
    }
    assert!(matches!(
        reg.pop_next_runnable("t1", worker_gen),
        PopOutcome::Run { item, .. } if item.queue_id == "q1"
    ));
}

#[test]
fn steer_ahead_of_paused_queue_keeps_paused_after_steer_pops() {
    let reg = TurnQueueRegistry::default();
    let EnqueuePlan::StartImmediately { worker_gen, .. } =
        reg.enqueue("t1", dummy_turn("t0", false)).unwrap()
    else {
        panic!("expected StartImmediately");
    };
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(matches!(
        reg.pause_on_cancel("t1"),
        Some(EngineStreamEvent::TurnQueueUpdated { paused: true, .. })
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    reg.finish_steer_cancel("t1");

    match reg.pop_next_runnable("t1", worker_gen) {
        PopOutcome::Run {
            item,
            event: EngineStreamEvent::TurnQueueUpdated { queued, paused, .. },
        } => {
            assert_eq!(item.queue_id, "s1");
            assert!(paused);
            assert_eq!(queued.len(), 1);
            assert_eq!(queued[0].queue_id, "q1");
        }
        _ => panic!("expected s1 to run and keep q1 paused"),
    }
    assert!(matches!(
        reg.pop_next_runnable("t1", worker_gen),
        PopOutcome::Stop { event: None }
    ));
    assert!(reg.lock_queues().unwrap().get("t1").unwrap().paused);
}

#[test]
fn cancel_on_empty_queue_leaves_unpaused_and_drains_prompt_enqueued_during_unwind() {
    let reg = TurnQueueRegistry::default();
    let EnqueuePlan::StartImmediately { worker_gen, .. } =
        reg.enqueue("t1", dummy_turn("t0", false)).unwrap()
    else {
        panic!("expected StartImmediately");
    };
    assert!(reg.pause_on_cancel("t1").is_none());
    assert!(!reg.lock_queues().unwrap().get("t1").unwrap().paused);

    assert!(matches!(
        reg.enqueue("t1", dummy_turn("p1", false)).unwrap(),
        EnqueuePlan::Queued {
            event: EngineStreamEvent::TurnQueueUpdated { paused: false, .. },
            spawn_drain: None,
        }
    ));
    assert!(matches!(
        reg.pop_next_runnable("t1", worker_gen),
        PopOutcome::Run { item, .. } if item.queue_id == "p1"
    ));

    let reg_direct = TurnQueueRegistry::default();
    reg_direct.increment_direct_active("t2");
    assert!(reg_direct.pause_on_cancel("t2").is_none());
    assert!(matches!(
        reg_direct.enqueue("t2", dummy_turn("p2", false)).unwrap(),
        EnqueuePlan::Queued {
            event: EngineStreamEvent::TurnQueueUpdated { paused: false, .. },
            spawn_drain: Some(_),
        }
    ));
}

#[test]
fn cancel_on_non_empty_queue_pauses_and_preserves_items() {
    let reg = TurnQueueRegistry::default();
    let EnqueuePlan::StartImmediately { worker_gen, .. } =
        reg.enqueue("t1", dummy_turn("t0", false)).unwrap()
    else {
        panic!("expected StartImmediately");
    };
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));

    assert!(matches!(
        reg.pause_on_cancel("t1"),
        Some(EngineStreamEvent::TurnQueueUpdated {
            queued,
            paused: true,
            ..
        }) if queued.len() == 1 && queued[0].queue_id == "q1"
    ));
    assert!(matches!(
        reg.pop_next_runnable("t1", worker_gen),
        PopOutcome::Stop { event: None }
    ));
    let guard = reg.lock_queues().unwrap();
    let entry = guard.get("t1").unwrap();
    assert!(entry.paused);
    assert_eq!(entry.queue.len(), 1);
    assert_eq!(entry.queue[0].queue_id, "q1");
}

#[test]
fn end_delete_pause_restores_unpaused_and_triggers_drain_worker() {
    let reg = TurnQueueRegistry::default();
    let EnqueuePlan::StartImmediately { worker_gen, .. } =
        reg.enqueue("t1", dummy_turn("t0", false)).unwrap()
    else {
        panic!("expected StartImmediately");
    };
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    {
        let mut map = reg.lock_queues().unwrap();
        let entry = map.get_mut("t1").unwrap();
        entry.paused_before_delete = entry.paused;
        entry.delete_pause_count = 1;
        entry.paused = true;
    }
    assert!(matches!(
        reg.pop_next_runnable("t1", worker_gen),
        PopOutcome::Stop { event: None }
    ));
    assert!(!reg.lock_queues().unwrap().get("t1").unwrap().worker_running);

    let plan = reg.end_delete_pause("t1");
    let Some(drain_gen) = plan.spawn_drain else {
        panic!("expected drain worker trigger");
    };
    assert!(matches!(
        plan.event,
        Some(EngineStreamEvent::TurnQueueUpdated {
            queued,
            paused: false,
            ..
        }) if queued.len() == 1 && queued[0].queue_id == "q1"
    ));
    assert!(matches!(
        reg.pop_next_runnable("t1", drain_gen),
        PopOutcome::Run { item, .. } if item.queue_id == "q1"
    ));
}

#[test]
fn end_delete_pause_keeps_paused_queue_without_spawning_drain() {
    let reg = TurnQueueRegistry::default();
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("t0", false)).unwrap(),
        EnqueuePlan::StartImmediately { .. }
    ));
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(reg.pause_on_cancel("t1").is_some());
    {
        let mut map = reg.lock_queues().unwrap();
        let entry = map.get_mut("t1").unwrap();
        entry.paused_before_delete = entry.paused;
        entry.delete_pause_count = 1;
        entry.worker_running = false;
    }

    let plan = reg.end_delete_pause("t1");
    assert!(plan.spawn_drain.is_none());
    assert!(plan.event.is_none());
    assert!(reg.lock_queues().unwrap().get("t1").unwrap().paused);
}

#[test]
fn rollback_steer_cancel_restores_unpaused_and_triggers_drain_worker() {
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
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued {
            spawn_drain: None,
            cancel_prev_paused: Some(false),
            ..
        }
    ));
    reg.clear_worker_running("t1", 1);

    let plan = reg.rollback_steer_cancel("t1", "s1", false);
    let Some(drain_gen) = plan.spawn_drain else {
        panic!("expected drain worker trigger after rollback");
    };
    assert!(matches!(
        plan.event,
        Some(EngineStreamEvent::TurnQueueUpdated {
            queued,
            paused: false,
            ..
        }) if queued.len() == 1 && queued[0].queue_id == "q1"
    ));
    assert!(matches!(
        reg.pop_next_runnable("t1", drain_gen),
        PopOutcome::Run { item, .. } if item.queue_id == "q1"
    ));
}

#[test]
fn rollback_steer_cancel_respects_error_pause_and_delete_pause() {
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
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued {
            cancel_prev_paused: Some(false),
            ..
        }
    ));
    assert!(reg.pause_on_turn_error("t1").is_some());
    reg.clear_worker_running("t1", 1);

    let plan = reg.rollback_steer_cancel("t1", "s1", false);
    assert!(plan.spawn_drain.is_none());
    assert!(matches!(
        plan.event,
        Some(EngineStreamEvent::TurnQueueUpdated {
            queued,
            paused: true,
            ..
        }) if queued.len() == 1 && queued[0].queue_id == "q1"
    ));

    let reg2 = TurnQueueRegistry::default();
    reg2.increment_direct_active("t2");
    assert!(matches!(
        reg2.enqueue("t2", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued {
            spawn_drain: Some(1),
            ..
        }
    ));
    {
        let mut map = reg2.lock_queues().unwrap();
        let entry = map.get_mut("t2").unwrap();
        entry.paused_before_delete = entry.paused;
        entry.delete_pause_count = 1;
        entry.paused = true;
        entry.worker_running = false;
    }
    assert!(matches!(
        reg2.steer("t2", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued {
            spawn_drain: None,
            cancel_prev_paused: Some(false),
            ..
        }
    ));
    let rollback = reg2.rollback_steer_cancel("t2", "s1", false);
    assert!(rollback.spawn_drain.is_none());
    let resume = reg2.end_delete_pause("t2");
    assert!(resume.spawn_drain.is_some());
    assert!(matches!(
        resume.event,
        Some(EngineStreamEvent::TurnQueueUpdated {
            queued,
            paused: false,
            ..
        }) if queued.len() == 1 && queued[0].queue_id == "q1"
    ));
}

#[test]
fn rollback_steer_cancel_when_already_removed_preserves_newer_pause_or_resume() {
    let reg = TurnQueueRegistry::default();
    reg.increment_direct_active("t1");
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    let (_removed, _plan) = reg.remove("t1", "s1").unwrap();
    assert!(reg.pause_on_cancel("t1").is_some());
    reg.clear_worker_running("t1", 1);

    let rollback = reg.rollback_steer_cancel("t1", "s1", false);
    assert!(rollback.spawn_drain.is_none());
    let snap = reg.snapshot_all();
    assert_eq!(snap.len(), 1);
    assert!(snap[0].paused);

    let reg2 = TurnQueueRegistry::default();
    reg2.increment_direct_active("t2");
    assert!(matches!(
        reg2.enqueue("t2", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(matches!(
        reg2.steer("t2", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    let (_removed, _plan) = reg2.remove("t2", "s1").unwrap();
    let (_ev, _spawn) = reg2.resume("t2").unwrap();
    let rollback2 = reg2.rollback_steer_cancel("t2", "s1", true);
    assert!(rollback2.event.is_none());
    let snap2 = reg2.snapshot_all();
    assert_eq!(snap2.len(), 1);
    assert!(!snap2[0].paused);
}

#[test]
fn remove_last_steer_respawns_drain_when_worker_not_running() {
    let reg = TurnQueueRegistry::default();
    reg.increment_direct_active("t1");
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    reg.clear_worker_running("t1", 1);

    let (removed, plan) = reg.remove("t1", "s1").unwrap();
    assert_eq!(removed.queue_id, "s1");
    assert!(plan.spawn_drain.is_some());
    assert!(matches!(
        plan.event,
        Some(EngineStreamEvent::TurnQueueUpdated {
            queued,
            paused: false,
            ..
        }) if queued.len() == 1 && queued[0].queue_id == "q1"
    ));
}

#[test]
fn pause_for_delete_during_steer_and_clear_for_thread_do_not_leave_sticky_pause() {
    let reg = TurnQueueRegistry::default();
    reg.increment_direct_active("t1");
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    reg.begin_delete_pause(&["t1".to_string()]);
    let resume_while_steer = reg.end_delete_pause("t1");
    assert!(resume_while_steer.event.is_none());
    assert!(resume_while_steer.spawn_drain.is_none());
    let snap_while_steer = reg.snapshot_all();
    assert_eq!(snap_while_steer.len(), 1);
    assert!(snap_while_steer[0].paused);
    assert!(matches!(
        reg.pop_next_runnable("t1", 1),
        PopOutcome::WaitSteer(_)
    ));
    reg.clear_worker_running("t1", 1);
    let (_removed, remove_plan) = reg.remove("t1", "s1").unwrap();
    assert!(matches!(
        remove_plan.event,
        Some(EngineStreamEvent::TurnQueueUpdated { paused: false, .. })
    ));
    assert!(remove_plan.spawn_drain.is_some());

    assert!(reg.pause_on_turn_error("t1").is_some());
    reg.begin_delete_pause(&["t1".to_string()]);
    reg.clear_for_thread("t1");
    let resume = reg.end_delete_pause("t1");
    assert!(resume.spawn_drain.is_none());
    assert!(reg.snapshot_all().is_empty());
}

#[test]
fn remove_last_non_steer_item_while_active_clears_paused_and_delete_pause() {
    let reg = TurnQueueRegistry::default();
    reg.increment_direct_active("t1");
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(reg.pause_on_turn_error("t1").is_some());
    let (_removed, plan) = reg.remove("t1", "q1").unwrap();
    assert!(matches!(
        plan.event,
        Some(EngineStreamEvent::TurnQueueUpdated {
            queued,
            paused: false,
            ..
        }) if queued.is_empty()
    ));
    assert!(reg.snapshot_all().is_empty());

    let reg2 = TurnQueueRegistry::default();
    reg2.increment_direct_active("t2");
    assert!(matches!(
        reg2.enqueue("t2", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(reg2.pause_on_turn_error("t2").is_some());
    reg2.begin_delete_pause(&["t2".to_string()]);
    let (_removed, plan_del) = reg2.remove("t2", "q1").unwrap();
    assert!(plan_del.spawn_drain.is_none());
    assert!(matches!(
        plan_del.event,
        Some(EngineStreamEvent::TurnQueueUpdated { paused: true, .. })
    ));
    let resume = reg2.end_delete_pause("t2");
    assert!(resume.spawn_drain.is_none());
    assert!(reg2.snapshot_all().is_empty());
}

#[test]
fn rollback_steer_cancel_on_empty_queue_while_active_clears_paused() {
    let reg = TurnQueueRegistry::default();
    reg.increment_direct_active("t1");
    assert!(matches!(
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    assert!(reg.pause_on_turn_error("t1").is_some());
    let rollback = reg.rollback_steer_cancel("t1", "s1", false);
    assert!(rollback.spawn_drain.is_none());
    assert!(reg.snapshot_all().is_empty());

    let reg2 = TurnQueueRegistry::default();
    reg2.increment_direct_active("t2");
    assert!(matches!(
        reg2.steer("t2", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    assert!(reg2.pause_on_turn_error("t2").is_some());
    reg2.begin_delete_pause(&["t2".to_string()]);
    let rollback2 = reg2.rollback_steer_cancel("t2", "s1", true);
    assert!(rollback2.spawn_drain.is_none());
    assert!(matches!(
        rollback2.event,
        Some(EngineStreamEvent::TurnQueueUpdated { paused: true, .. })
    ));
    let resume2 = reg2.end_delete_pause("t2");
    assert!(resume2.spawn_drain.is_none());
    assert!(reg2.snapshot_all().is_empty());
}

#[test]
fn is_worker_active_tracks_matching_generation_and_shutdown() {
    let reg = TurnQueueRegistry::default();
    assert!(!reg.is_worker_active("t1", 1));
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::StartImmediately { worker_gen: 1, .. }
    ));
    assert!(reg.is_worker_active("t1", 1));
    assert!(!reg.is_worker_active("t1", 2));
    reg.clear_worker_running("t1", 1);
    assert!(!reg.is_worker_active("t1", 1));

    assert!(matches!(
        reg.enqueue("t2", dummy_turn("q2", false)).unwrap(),
        EnqueuePlan::StartImmediately { worker_gen: 1, .. }
    ));
    assert!(reg.is_worker_active("t2", 1));
    reg.abort_all_workers();
    assert!(!reg.is_worker_active("t2", 1));
}

#[test]
fn drain_resume_and_new_submissions_suppressed_after_abort_all_workers() {
    let reg = TurnQueueRegistry::default();
    reg.increment_direct_active("t1");
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q1", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s1", true)).unwrap(),
        SteerPlan::Queued { .. }
    ));
    reg.begin_delete_pause(&["t2".to_string()]);
    assert!(matches!(
        reg.enqueue("t2", dummy_turn("q-del", false)).unwrap(),
        EnqueuePlan::Queued { .. }
    ));
    reg.abort_all_workers();

    let rollback = reg.rollback_steer_cancel("t1", "s1", false);
    assert!(rollback.spawn_drain.is_none());
    let resume_del = reg.end_delete_pause("t2");
    assert!(resume_del.spawn_drain.is_none());
    let (_ev, resume_spawn) = reg.resume("t1").unwrap();
    assert!(resume_spawn.is_none());
    assert!(matches!(
        reg.enqueue("t1", dummy_turn("q2", false)).unwrap(),
        EnqueuePlan::Queued {
            spawn_drain: None,
            ..
        }
    ));
    assert!(matches!(
        reg.steer("t1", dummy_turn("s2", true)).unwrap(),
        SteerPlan::Queued {
            spawn_drain: None,
            ..
        }
    ));
    let (_removed, remove_plan) = reg.remove("t1", "s2").unwrap();
    assert!(remove_plan.spawn_drain.is_none());
}
