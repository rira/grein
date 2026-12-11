use super::*;

#[test]
fn pty_cell_compact_json_serializes_blank_to_empty_object_and_roundtrips() {
    let blank = PtyCell::default();
    let blank_json = serde_json::to_string(&blank).expect("serialize blank cell");
    assert_eq!(blank_json, "{}");
    let blank_decoded: PtyCell = serde_json::from_str(&blank_json).expect("decode {}");
    assert_eq!(blank_decoded, blank);

    let legacy_json = r#"{"contents":"","fg":"Default","bg":"Default","bold":false,"italic":false,"underline":false,"inverse":false,"is_wide_continuation":false}"#;
    let legacy_decoded: PtyCell = serde_json::from_str(legacy_json).expect("decode legacy");
    assert_eq!(legacy_decoded, blank);

    let styled = PtyCell {
        contents: "🦀".to_string(),
        fg: PtyColor::Rgb(255, 128, 0),
        bg: PtyColor::Indexed(17),
        bold: true,
        italic: true,
        underline: true,
        inverse: true,
        is_wide_continuation: false,
    };
    let styled_json = serde_json::to_string(&styled).expect("serialize styled");
    assert!(!styled_json.contains("is_wide_continuation"));
    let styled_decoded: PtyCell = serde_json::from_str(&styled_json).expect("decode styled");
    assert_eq!(styled_decoded, styled);

    let wide_cont = PtyCell {
        contents: String::new(),
        is_wide_continuation: true,
        ..PtyCell::default()
    };
    let cont_json = serde_json::to_string(&wide_cont).expect("serialize wide cont");
    assert_eq!(cont_json, r#"{"is_wide_continuation":true}"#);
    let cont_decoded: PtyCell = serde_json::from_str(&cont_json).expect("decode wide cont");
    assert_eq!(cont_decoded, wide_cont);
}

#[test]
fn pty_screen_snapshot_compact_serialization_preserves_grid_invariants() {
    let mut cells = vec![vec![PtyCell::default(); 80]; 24];
    cells[0][0] = PtyCell {
        contents: "$".to_string(),
        fg: PtyColor::Indexed(2),
        bold: true,
        ..PtyCell::default()
    };
    cells[0][1] = PtyCell {
        contents: " ".to_string(),
        ..PtyCell::default()
    };
    let snap = PtyScreenSnapshot {
        rows: 24,
        cols: 80,
        cells,
        cursor_row: 0,
        cursor_col: 2,
        ..PtyScreenSnapshot::default()
    };
    let json = serde_json::to_string(&snap).expect("serialize snapshot");
    assert!(
        json.len() < 10_000,
        "expected compact snapshot JSON < 10KB, got {} bytes",
        json.len()
    );
    let decoded: PtyScreenSnapshot = serde_json::from_str(&json).expect("decode snapshot");
    assert_eq!(decoded, snap);
    assert_eq!(decoded.cells.len(), 24);
    assert!(decoded.cells.iter().all(|row| row.len() == 80));
}

#[test]
fn v0120_diff_stats_and_thread_merged_serde_backwards_compat() {
    let legacy_meta: ThreadMeta = serde_json::from_str(
        r#"{"thread_id":"t-1","parent_thread_id":null,"inherited_turn_count":0}"#,
    )
    .expect("decode legacy ThreadMeta");
    assert_eq!(legacy_meta.git_added, 0);
    assert_eq!(legacy_meta.git_deleted, 0);

    let legacy_wt: WorktreeEntry = serde_json::from_str(
        r#"{"repo_root":"/r","repo_name":"r","path":"/r","branch":"main","head_short":null,"is_primary":true,"is_detached":false,"is_grein_managed":false,"dirty_count":1,"attached_thread_ids":[]}"#,
    )
    .expect("decode legacy WorktreeEntry");
    assert_eq!(legacy_wt.added_lines, 0);
    assert_eq!(legacy_wt.deleted_lines, 0);

    let legacy_merged: EngineStreamEvent = serde_json::from_str(
        r#"{"ThreadMerged":{"thread_id":"t-2","target_thread_id":"t-1","summary":"done"}}"#,
    )
    .expect("decode legacy ThreadMerged");
    assert_eq!(
        legacy_merged,
        EngineStreamEvent::ThreadMerged {
            thread_id: "t-2".to_string(),
            target_thread_id: "t-1".to_string(),
            summary: "done".to_string(),
            source_title: None,
            git_branch: None,
            diff_stats: None,
        }
    );
    let legacy_merged_json = serde_json::to_string(&legacy_merged).expect("encode");
    assert!(!legacy_merged_json.contains("source_title"));
    assert!(!legacy_merged_json.contains("git_branch"));
    assert!(!legacy_merged_json.contains("diff_stats"));

    let enriched = EngineStreamEvent::ThreadMerged {
        thread_id: "t-2".to_string(),
        target_thread_id: "t-1".to_string(),
        summary: "done".to_string(),
        source_title: Some("feat-auth".to_string()),
        git_branch: Some("feat/auth".to_string()),
        diff_stats: Some((15, 3)),
    };
    let encoded = serde_json::to_string(&enriched).expect("encode enriched");
    let decoded: EngineStreamEvent = serde_json::from_str(&encoded).expect("decode enriched");
    assert_eq!(decoded, enriched);
}
