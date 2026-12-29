use uuid::Uuid;

use crate::error::CoreError;
use crate::model::{AuthorRole, ConversationNode, NodeId, RaceId, ThreadId};
use crate::port::dto::{
    LiveThreadPhase, RaceApplyPreflight, RaceResolutionMode, RaceSnapshot, RaceStatus,
    RacerSnapshot, RacerStatus,
};
use crate::port::outbound::RaceRepository;

use super::SqliteStorage;

fn setup_node_and_thread(storage: &SqliteStorage) -> (NodeId, ThreadId) {
    let root = ConversationNode::new_root(AuthorRole::User, "race prompt");
    storage.insert_node(&root).expect("insert root node");
    let thread_id = storage
        .create_thread(root.id.0, Uuid::now_v7())
        .expect("create thread");
    (root.id, thread_id)
}

fn create_child_thread(
    storage: &SqliteStorage,
    fork_node_id: NodeId,
    parent: ThreadId,
) -> ThreadId {
    storage
        .create_thread_with_parent(
            fork_node_id,
            Uuid::now_v7().into(),
            Some("racer"),
            Some(parent),
        )
        .expect("create racer thread")
}

fn sample_racer(slot: u8, thread_id: ThreadId) -> RacerSnapshot {
    RacerSnapshot {
        slot,
        thread_id,
        provider_id: Some("claude".to_string()),
        model_override: Some("sonnet".to_string()),
        effort_override: Some("high".to_string()),
        label: Some(format!("Racer {slot}")),
        worktree_path: Some(format!("/tmp/wt-{slot}")),
        branch_name: Some(format!("race/slot-{slot}")),
        status: RacerStatus::Running,
        live_phase: Some(LiveThreadPhase::Thinking {
            snippet: Some("evaluating".to_string()),
            elapsed_s: 3,
        }),
        started_at_ms: Some(1_000 + i64::from(slot)),
        ended_at_ms: None,
        elapsed_ms: Some(250),
        files_changed: 1,
        insertions: 10,
        deletions: 2,
        input_tokens: 100,
        output_tokens: 40,
        preflight: Some(RaceApplyPreflight::Clean),
        error: None,
    }
}

fn sample_race(
    id: RaceId,
    parent_thread_id: ThreadId,
    fork_node_id: NodeId,
    workspace_root: &str,
    created_at_ms: i64,
    racers: Vec<RacerSnapshot>,
) -> RaceSnapshot {
    RaceSnapshot {
        id,
        parent_thread_id,
        fork_node_id,
        prompt: "Implement feature X".to_string(),
        workspace_root: workspace_root.to_string(),
        base_cwd: workspace_root.to_string(),
        base_ref: Some("deadbeef".to_string()),
        base_branch: Some("main".to_string()),
        base_dirty: true,
        status: RaceStatus::Running,
        winner_thread_id: None,
        resolution_mode: None,
        created_at_ms,
        resolved_at_ms: None,
        racers,
    }
}

#[test]
fn upsert_get_update_and_delete_race_roundtrips_all_fields() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    assert!(storage
        .table_exists("race_sessions")
        .expect("race_sessions exists"));
    assert!(storage
        .table_exists("race_racers")
        .expect("race_racers exists"));

    let (fork_node_id, parent_thread_id) = setup_node_and_thread(&storage);
    let r0_tid = create_child_thread(&storage, fork_node_id, parent_thread_id);
    let r1_tid = create_child_thread(&storage, fork_node_id, parent_thread_id);

    let repo: &dyn RaceRepository = &storage;
    let mut r0 = sample_racer(0, r0_tid);
    r0.preflight = Some(RaceApplyPreflight::Conflicts {
        files: vec!["src/main.rs".to_string()],
    });
    let mut r1 = sample_racer(1, r1_tid);
    r1.status = RacerStatus::WaitingPermission;
    r1.live_phase = Some(LiveThreadPhase::PermissionRequired {
        tool_name: Some("bash".to_string()),
    });
    r1.preflight = Some(RaceApplyPreflight::DirtyTarget { dirty_files: 2 });

    // Insert out of slot order to verify slot ASC sorting on read.
    let race_id = RaceId::new_v7();
    let mut race = sample_race(
        race_id,
        parent_thread_id,
        fork_node_id,
        "/ws/one",
        1_700_000_000_000,
        vec![r1.clone(), r0.clone()],
    );
    repo.upsert_race(&race).expect("insert race");

    let fetched = repo
        .get_race(&race_id)
        .expect("get_race")
        .expect("race present");
    assert_eq!(fetched.racers, vec![r0.clone(), r1.clone()]);
    assert_eq!(fetched.id, race.id);
    assert_eq!(fetched.status, RaceStatus::Running);
    assert!(fetched.base_dirty);

    // Update in place: resolve race and keep only r0.
    race.status = RaceStatus::Resolved;
    race.winner_thread_id = Some(r0_tid);
    race.resolution_mode = Some(RaceResolutionMode::Apply);
    race.resolved_at_ms = Some(1_700_000_010_000);
    r0.status = RacerStatus::Applied;
    r0.ended_at_ms = Some(1_700_000_009_000);
    r0.live_phase = Some(LiveThreadPhase::Idle);
    race.racers = vec![r0.clone()];
    repo.upsert_race(&race).expect("update race");

    let updated = repo
        .get_race(&race_id)
        .expect("get updated")
        .expect("race present");
    assert_eq!(updated, race);

    assert!(repo
        .find_race_by_racer_thread(&r1_tid)
        .expect("find removed racer")
        .is_none());
    assert_eq!(
        repo.find_race_by_racer_thread(&r0_tid)
            .expect("find active racer"),
        Some(race.clone())
    );

    assert!(repo.delete_race(&race_id).expect("delete_race"));
    assert!(!repo.delete_race(&race_id).expect("delete_race again"));
    assert!(repo.get_race(&race_id).expect("get after delete").is_none());
}

#[test]
fn list_races_and_workspace_filter_sort_newest_first() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let (node_id, parent_id) = setup_node_and_thread(&storage);

    let id_old = RaceId::from(Uuid::from_u128(1));
    let id_tie_low = RaceId::from(Uuid::from_u128(2));
    let id_tie_high = RaceId::from(Uuid::from_u128(3));
    let id_other_ws = RaceId::from(Uuid::from_u128(4));

    storage
        .upsert_race(&sample_race(
            id_old,
            parent_id,
            node_id,
            "/ws/a",
            100,
            vec![],
        ))
        .expect("upsert old");
    storage
        .upsert_race(&sample_race(
            id_tie_low,
            parent_id,
            node_id,
            "/ws/a",
            200,
            vec![],
        ))
        .expect("upsert tie low");
    storage
        .upsert_race(&sample_race(
            id_tie_high,
            parent_id,
            node_id,
            "/ws/a",
            200,
            vec![],
        ))
        .expect("upsert tie high");
    storage
        .upsert_race(&sample_race(
            id_other_ws,
            parent_id,
            node_id,
            "/ws/b",
            300,
            vec![],
        ))
        .expect("upsert other ws");

    let all_ids: Vec<RaceId> = storage
        .list_races()
        .expect("list_races")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(all_ids, vec![id_other_ws, id_tie_high, id_tie_low, id_old]);

    let ws_a_ids: Vec<RaceId> = storage
        .list_races_for_workspace("/ws/a")
        .expect("list_races_for_workspace")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ws_a_ids, vec![id_tie_high, id_tie_low, id_old]);
}

#[test]
fn defensive_upsert_handles_missing_winner_or_deleted_racer_and_validates_bounds() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let (node_id, parent_id) = setup_node_and_thread(&storage);
    let existing_racer = create_child_thread(&storage, node_id, parent_id);
    let deleted_racer = ThreadId::new_v7();
    let missing_winner = ThreadId::new_v7();

    let race_id = RaceId::new_v7();
    let mut race = sample_race(
        race_id,
        parent_id,
        node_id,
        "/ws/defensive",
        500,
        vec![
            sample_racer(0, existing_racer),
            sample_racer(1, deleted_racer),
        ],
    );
    race.winner_thread_id = Some(missing_winner);

    storage
        .upsert_race(&race)
        .expect("defensive upsert succeeds");
    let stored = storage
        .get_race(&race_id)
        .expect("get_race")
        .expect("stored race");
    assert_eq!(stored.winner_thread_id, None);
    assert_eq!(stored.racers.len(), 1);
    assert_eq!(stored.racers[0].thread_id, existing_racer);

    // Deleting winner/racer thread sets winner_thread_id = NULL and cascades racer row.
    race.winner_thread_id = Some(existing_racer);
    storage.upsert_race(&race).expect("set existing winner");
    assert!(storage
        .delete_thread(existing_racer)
        .expect("delete racer thread"));
    let after_racer_delete = storage
        .get_race(&race_id)
        .expect("get after racer delete")
        .expect("race survives racer thread deletion");
    assert_eq!(after_racer_delete.winner_thread_id, None);
    assert!(after_racer_delete.racers.is_empty());

    // Invalid slot (>= 3) is rejected.
    let mut bad_slot = sample_race(
        race_id,
        parent_id,
        node_id,
        "/ws/defensive",
        500,
        vec![sample_racer(3, parent_id)],
    );
    assert!(matches!(
        storage.upsert_race(&bad_slot),
        Err(CoreError::Validation(_))
    ));

    // Missing parent_thread_id returns ThreadNotFound.
    bad_slot.racers.clear();
    bad_slot.parent_thread_id = ThreadId::new_v7();
    assert!(matches!(
        storage.upsert_race(&bad_slot),
        Err(CoreError::ThreadNotFound(_))
    ));

    // Deleting parent thread cascades to race_sessions.
    assert!(storage.delete_thread(parent_id).expect("delete parent"));
    assert!(storage
        .get_race(&race_id)
        .expect("get after parent delete")
        .is_none());
}

#[test]
fn corrupt_optional_racer_json_is_ignored_across_all_race_queries() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let (node_id, parent_id) = setup_node_and_thread(&storage);
    let r0_tid = create_child_thread(&storage, node_id, parent_id);
    let r1_tid = create_child_thread(&storage, node_id, parent_id);

    let race_id = RaceId::new_v7();
    let workspace = "/ws/corrupt-json";
    let race = sample_race(
        race_id,
        parent_id,
        node_id,
        workspace,
        1_700_000_000_123,
        vec![sample_racer(0, r0_tid), sample_racer(1, r1_tid)],
    );
    storage.upsert_race(&race).expect("upsert race");

    {
        let conn = storage.lock().expect("lock sqlite");
        conn.execute(
            "UPDATE race_racers SET live_phase_json = ?1, preflight_json = ?2 WHERE thread_id = ?3",
            rusqlite::params![
                "{not valid json",
                "\"InvalidPreflightVariant\"",
                r0_tid.to_string(),
            ],
        )
        .expect("corrupt r0 optional json");
        conn.execute(
            "UPDATE race_racers SET live_phase_json = ?1, preflight_json = ?2 WHERE thread_id = ?3",
            rusqlite::params![
                "\"InvalidPhaseVariant\"",
                "{\"unexpected\": [1, 2, 3",
                r1_tid.to_string(),
            ],
        )
        .expect("corrupt r1 optional json");
    }

    let assert_corrupt_fields_cleared = |snapshot: &RaceSnapshot| {
        assert_eq!(snapshot.id, race_id);
        assert_eq!(snapshot.racers.len(), 2);
        for racer in &snapshot.racers {
            assert_eq!(racer.live_phase, None);
            assert_eq!(racer.preflight, None);
        }
    };

    let by_id = storage
        .get_race(&race_id)
        .expect("get_race succeeds with corrupt optional json")
        .expect("race exists");
    assert_corrupt_fields_cleared(&by_id);

    let all_races = storage
        .list_races()
        .expect("list_races succeeds with corrupt optional json");
    assert_eq!(all_races.len(), 1);
    assert_corrupt_fields_cleared(&all_races[0]);

    let ws_races = storage
        .list_races_for_workspace(workspace)
        .expect("list_races_for_workspace succeeds with corrupt optional json");
    assert_eq!(ws_races.len(), 1);
    assert_corrupt_fields_cleared(&ws_races[0]);

    let by_racer = storage
        .find_race_by_racer_thread(&r0_tid)
        .expect("find_race_by_racer_thread succeeds with corrupt optional json")
        .expect("race exists by racer thread");
    assert_corrupt_fields_cleared(&by_racer);
}

#[test]
fn list_races_and_workspace_batch_hydrates_multiple_races_in_slot_order() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let (node_id, parent_id) = setup_node_and_thread(&storage);

    let r1_s0 = create_child_thread(&storage, node_id, parent_id);
    let r1_s1 = create_child_thread(&storage, node_id, parent_id);
    let r2_s0 = create_child_thread(&storage, node_id, parent_id);
    let r2_s2 = create_child_thread(&storage, node_id, parent_id);
    let r3_s1 = create_child_thread(&storage, node_id, parent_id);

    let race1_id = RaceId::from(Uuid::from_u128(101));
    let race2_id = RaceId::from(Uuid::from_u128(102));
    let race3_id = RaceId::from(Uuid::from_u128(103));
    let race_empty_id = RaceId::from(Uuid::from_u128(104));

    storage
        .upsert_race(&sample_race(
            race1_id,
            parent_id,
            node_id,
            "/ws/batch",
            100,
            vec![sample_racer(1, r1_s1), sample_racer(0, r1_s0)],
        ))
        .expect("upsert race1");
    storage
        .upsert_race(&sample_race(
            race2_id,
            parent_id,
            node_id,
            "/ws/batch",
            200,
            vec![sample_racer(2, r2_s2), sample_racer(0, r2_s0)],
        ))
        .expect("upsert race2");
    storage
        .upsert_race(&sample_race(
            race3_id,
            parent_id,
            node_id,
            "/ws/other",
            300,
            vec![sample_racer(1, r3_s1)],
        ))
        .expect("upsert race3");
    storage
        .upsert_race(&sample_race(
            race_empty_id,
            parent_id,
            node_id,
            "/ws/batch",
            50,
            vec![],
        ))
        .expect("upsert empty race");

    let all = storage.list_races().expect("list_races");
    assert_eq!(all.len(), 4);
    assert_eq!(all[0].id, race3_id);
    assert_eq!(
        all[0]
            .racers
            .iter()
            .map(|r| (r.slot, r.thread_id))
            .collect::<Vec<_>>(),
        vec![(1, r3_s1)]
    );
    assert_eq!(all[1].id, race2_id);
    assert_eq!(
        all[1]
            .racers
            .iter()
            .map(|r| (r.slot, r.thread_id))
            .collect::<Vec<_>>(),
        vec![(0, r2_s0), (2, r2_s2)]
    );
    assert_eq!(all[2].id, race1_id);
    assert_eq!(
        all[2]
            .racers
            .iter()
            .map(|r| (r.slot, r.thread_id))
            .collect::<Vec<_>>(),
        vec![(0, r1_s0), (1, r1_s1)]
    );
    assert_eq!(all[3].id, race_empty_id);
    assert!(all[3].racers.is_empty());

    let ws_batch = storage
        .list_races_for_workspace("/ws/batch")
        .expect("list_races_for_workspace");
    assert_eq!(ws_batch.len(), 3);
    assert_eq!(ws_batch[0].id, race2_id);
    assert_eq!(ws_batch[0].racers.len(), 2);
    assert_eq!(ws_batch[1].id, race1_id);
    assert_eq!(ws_batch[1].racers.len(), 2);
    assert_eq!(ws_batch[2].id, race_empty_id);
    assert!(ws_batch[2].racers.is_empty());
}

#[test]
fn list_races_hydrates_across_racer_batch_chunk_boundary() {
    let storage = SqliteStorage::in_memory().expect("in-memory sqlite");
    let (node_id, parent_id) = setup_node_and_thread(&storage);
    let workspace = "/ws/chunk-boundary";
    let total_races = 505usize;

    let mut expected = Vec::with_capacity(total_races);
    for i in 0..total_races {
        let race_id = RaceId::from(Uuid::from_u128((i + 1) as u128));
        let racer_tid = create_child_thread(&storage, node_id, parent_id);
        let race = sample_race(
            race_id,
            parent_id,
            node_id,
            workspace,
            1_000 + i as i64,
            vec![sample_racer(0, racer_tid)],
        );
        storage.upsert_race(&race).expect("upsert chunked race");
        expected.push((race_id, racer_tid));
    }
    expected.reverse();

    let all = storage.list_races().expect("list_races across chunks");
    assert_eq!(all.len(), total_races);
    for (actual, (expected_id, expected_racer_tid)) in all.iter().zip(&expected) {
        assert_eq!(actual.id, *expected_id);
        assert_eq!(actual.racers.len(), 1);
        assert_eq!(actual.racers[0].slot, 0);
        assert_eq!(actual.racers[0].thread_id, *expected_racer_tid);
    }

    let ws_races = storage
        .list_races_for_workspace(workspace)
        .expect("list_races_for_workspace across chunks");
    assert_eq!(ws_races.len(), total_races);
    assert_eq!(ws_races[0].id, expected[0].0);
    assert_eq!(ws_races[0].racers[0].thread_id, expected[0].1);
    assert_eq!(ws_races[total_races - 1].id, expected[total_races - 1].0);
    assert_eq!(
        ws_races[total_races - 1].racers[0].thread_id,
        expected[total_races - 1].1
    );
}

#[test]
fn race_reads_observe_consistent_wal_snapshot_under_concurrent_writes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let dir = std::env::temp_dir().join(format!("grein-race-wal-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let db_path = dir.join("session.db");

    let writer = SqliteStorage::open(&db_path).expect("open writer");
    let reader = SqliteStorage::open(&db_path).expect("open reader");

    let (node_id, parent_id) = setup_node_and_thread(&writer);
    let r0_tid = create_child_thread(&writer, node_id, parent_id);
    let r1_tid = create_child_thread(&writer, node_id, parent_id);
    let workspace = "/ws/wal-snapshot";
    let race_id = RaceId::new_v7();

    let mut state_one = sample_race(
        race_id,
        parent_id,
        node_id,
        workspace,
        1_000,
        vec![sample_racer(0, r0_tid)],
    );
    state_one.prompt = "one".to_string();

    let mut state_two = sample_race(
        race_id,
        parent_id,
        node_id,
        workspace,
        1_000,
        vec![sample_racer(0, r0_tid), sample_racer(1, r1_tid)],
    );
    state_two.prompt = "two".to_string();

    writer.upsert_race(&state_one).expect("seed race");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_writer = Arc::clone(&stop);
    let s1 = state_one.clone();
    let s2 = state_two.clone();
    let handle = std::thread::spawn(move || {
        let mut toggle = false;
        while !stop_writer.load(Ordering::Relaxed) {
            let next = if toggle { &s1 } else { &s2 };
            writer.upsert_race(next).expect("toggle race");
            toggle = !toggle;
        }
    });

    let assert_consistent = |snap: &RaceSnapshot, op: &str| {
        let expected = match snap.prompt.as_str() {
            "one" => 1,
            "two" => 2,
            other => panic!("unexpected prompt {other}"),
        };
        assert_eq!(
            snap.racers.len(),
            expected,
            "{op} observed torn snapshot: prompt={} racers={}",
            snap.prompt,
            snap.racers.len()
        );
    };

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut iterations = 0usize;
    while std::time::Instant::now() < deadline && iterations < 500 {
        if let Some(race) = reader.get_race(&race_id).expect("get_race") {
            assert_consistent(&race, "get_race");
        }
        for race in reader.list_races().expect("list_races") {
            assert_consistent(&race, "list_races");
        }
        for race in reader
            .list_races_for_workspace(workspace)
            .expect("list_races_for_workspace")
        {
            assert_consistent(&race, "list_races_for_workspace");
        }
        if let Some(race) = reader
            .find_race_by_racer_thread(&r0_tid)
            .expect("find_race_by_racer_thread")
        {
            assert_consistent(&race, "find_race_by_racer_thread");
        }
        iterations += 1;
    }

    stop.store(true, Ordering::Relaxed);
    handle.join().expect("join writer");
    drop(reader);
    let _ = std::fs::remove_dir_all(&dir);
}
