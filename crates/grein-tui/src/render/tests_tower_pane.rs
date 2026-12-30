use ratatui::backend::TestBackend;
use ratatui::widgets::Borders;
use ratatui::Terminal;

use super::tower_pane::{
    render_control_tower_with_snapshot, render_group_fleet_lines, TowerPaneRenderResult,
    TowerViewInput,
};
use crate::app::control_tower::ArmedProtectedApproval;
use crate::app::tower_rows::{
    TowerFilter, TowerPendingPermissionPreview, TowerPermissionMode, TowerPhaseTone, TowerRow,
    TowerSnapshot,
};
use crate::theme::{ThemePalette, ThemePreset};

fn sample_row(id: &str, title: &str, tone: TowerPhaseTone, phase_label: &str) -> TowerRow {
    TowerRow {
        thread_id: id.to_string(),
        title: title.to_string(),
        branch: Some("feat/tower".to_string()),
        provider: Some("claude".to_string()),
        model: Some("sonnet".to_string()),
        is_terminal: false,
        profile_badge: None,
        profile_badge_tone: None,
        profile_prompt_on_enter: false,
        urgency_rank: 2,
        phase_label: phase_label.to_string(),
        phase_tone: tone,
        active_subagents: 0,
        queued_turns: 0,
        queue_paused: false,
        diff_added: 0,
        diff_deleted: 0,
        diff_dirty: 0,
        billed_tokens: 0,
        context_used: None,
        context_window: None,
        pending_permission: None,
        is_pinned: false,
        is_active: false,
        has_unread: false,
        is_recent: true,
    }
}

fn render_buffer_text(
    width: u16,
    height: u16,
    snapshot: &TowerSnapshot,
    input: &TowerViewInput<'_>,
) -> (String, TowerPaneRenderResult) {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut result = TowerPaneRenderResult {
        scroll_y: 0,
        max_scroll: 0,
        inner_rect: None,
        hit_map: Vec::new(),
    };
    term.draw(|f| {
        result = render_control_tower_with_snapshot(f, f.area(), snapshot, input, &theme);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    (out, result)
}

#[test]
fn renders_summary_columns_and_bottom_preview_strip_for_permission() {
    let mut r1 = sample_row(
        "t1",
        "Deploy Check",
        TowerPhaseTone::Attention,
        "⚠ approve: bash",
    );
    r1.profile_badge = Some("PROD-RW".to_string());
    r1.profile_badge_tone = Some("error".to_string());
    r1.profile_prompt_on_enter = true;
    r1.active_subagents = 2;
    r1.diff_added = 14;
    r1.diff_deleted = 3;
    r1.billed_tokens = 11_800;
    r1.pending_permission = Some(TowerPendingPermissionPreview {
        request_id: "req-1".to_string(),
        tool_name: Some("bash".to_string()),
        command_preview: "kubectl\napply\t-f deploy.yaml".to_string(),
        option_count: 3,
    });
    let r2 = sample_row("t2", "日本語ブランチ", TowerPhaseTone::Idle, "idle");

    let snap = TowerSnapshot {
        rows: vec![r1, r2],
        inbox_rows: Vec::new(),
        inbox_count: 0,
        attention_count: 1,
        active_count: 0,
        idle_count: 1,
        subagent_count: 2,
        queued_count: 0,
        total_threads: 2,
        hidden_quiet_count: 0,
    };
    let input = TowerViewInput {
        scope_label: "Workspace",
        filter: TowerFilter::All,
        selected_row: 0,
        armed_protected_approval: None,
        scroll_y: 0,
        ensure_selected_visible: true,
        borders: Borders::ALL,
        pane_focused: true,
        slot_badge: None,
    };

    let (out, res) = render_buffer_text(112, 14, &snap, &input);
    assert!(out.contains("◈ Control Tower · Workspace"), "{out}");
    assert!(!out.contains("Stage · ◈ Control Tower"), "{out}");
    assert!(out.contains("TOWER · LIVE"), "{out}");
    assert_eq!(out.matches("[Filter: All]").count(), 1, "{out}");
    assert!(out.contains("⚠ 1 attention"), "{out}");
    assert!(out.contains("+14 -3"), "{out}");
    assert!(out.contains("11.8k"), "{out}");
    assert!(out.contains("[PROD-RW]"), "{out}");
    assert!(out.contains("kubectl apply -f deploy.yaml"), "{out}");
    assert!(
        out.contains("y allow once · a allow session · n deny · Enter jump"),
        "{out}"
    );
    assert!(!out.contains('\u{2716}'));
    assert_eq!(res.hit_map.len(), 2);
    assert_eq!(res.hit_map[0].thread_id, "t1");
    assert_eq!(res.hit_map[1].thread_id, "t2");
    assert_eq!(res.hit_map[1].screen_y, res.hit_map[0].screen_y + 1);

    let armed = ArmedProtectedApproval {
        request_id: "req-1".to_string(),
        thread_id: "t1".to_string(),
        mode: TowerPermissionMode::AllowSession,
        profile_badge: Some("PROD-RW".to_string()),
        tool_name: Some("bash".to_string()),
        armed_at: std::time::Instant::now(),
    };
    let armed_input = TowerViewInput {
        armed_protected_approval: Some(&armed),
        ..input
    };
    let (armed_out, _) = render_buffer_text(112, 14, &snap, &armed_input);
    assert!(
        armed_out.contains(
            "Confirm [PROD-RW] allow_session on bash? Press same key again to execute · Esc cancel"
        ),
        "{armed_out}"
    );
}

#[test]
fn clamps_scroll_to_keep_selected_row_visible_and_renders_narrow_widths_safely() {
    let rows: Vec<TowerRow> = (0..10)
        .map(|i| {
            sample_row(
                &format!("t-{i}"),
                &format!("日本語スレッド-{i}"),
                TowerPhaseTone::Active,
                "thinking",
            )
        })
        .collect();
    let snap = TowerSnapshot {
        rows,
        inbox_rows: Vec::new(),
        inbox_count: 0,
        attention_count: 0,
        active_count: 10,
        idle_count: 0,
        subagent_count: 0,
        queued_count: 0,
        total_threads: 10,
        hidden_quiet_count: 0,
    };
    let input = TowerViewInput {
        scope_label: "Workspace",
        filter: TowerFilter::Active,
        selected_row: 8,
        armed_protected_approval: None,
        scroll_y: 0,
        ensure_selected_visible: true,
        borders: Borders::ALL,
        pane_focused: true,
        slot_badge: Some("Stage"),
    };

    let (out, res) = render_buffer_text(42, 10, &snap, &input);
    assert!(
        res.scroll_y > 0,
        "expected scroll_y to track row 8, got {}",
        res.scroll_y
    );
    assert!(
        res.hit_map.iter().any(|h| h.thread_id == "t-8"),
        "{:?}",
        res.hit_map
    );
    assert!(
        out.contains("日") && out.contains("本") && out.contains("語"),
        "{out}"
    );
    assert!(!out.contains('\u{2716}'));
}

#[test]
fn render_group_fleet_lines_formats_empty_and_populated_snapshots() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let empty = render_group_fleet_lines(&TowerSnapshot::default(), 80, &theme);
    assert_eq!(empty.len(), 1);

    let mut row = sample_row(
        "a1",
        "Sub-agent Worker",
        TowerPhaseTone::Active,
        "tool: read",
    );
    row.diff_added = 5;
    row.diff_deleted = 1;
    row.billed_tokens = 2_400;
    let snap = TowerSnapshot {
        rows: vec![row],
        inbox_rows: Vec::new(),
        inbox_count: 0,
        attention_count: 0,
        active_count: 1,
        idle_count: 0,
        subagent_count: 0,
        queued_count: 0,
        total_threads: 1,
        hidden_quiet_count: 0,
    };
    let lines = render_group_fleet_lines(&snap, 90, &theme);
    assert_eq!(lines.len(), 3);
    let plain: String = lines[2].spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(plain.contains("Sub-agent Worker"), "{plain}");
    assert!(plain.contains("+5 -1"), "{plain}");
    assert!(plain.contains("2.4k"), "{plain}");
}

#[test]
fn compute_tower_modal_rect_centers_wide_modal_and_handles_tiny_terminals() {
    use super::tower_pane::compute_tower_modal_rect;
    use ratatui::layout::Rect;

    let wide = compute_tower_modal_rect(Rect::new(0, 0, 128, 28));
    assert_eq!(wide, Rect::new(5, 2, 117, 23));

    let tiny = compute_tower_modal_rect(Rect::new(0, 0, 20, 8));
    assert_eq!(tiny, Rect::new(1, 1, 18, 6));

    let micro = compute_tower_modal_rect(Rect::new(0, 0, 1, 1));
    assert_eq!(micro, Rect::new(0, 0, 1, 1));

    let zero = compute_tower_modal_rect(Rect::new(0, 0, 0, 0));
    assert_eq!(zero, Rect::new(0, 0, 0, 0));
}

#[test]
fn recent_filter_renders_single_border_pill_quiet_hint_and_empty_state() {
    let snap = TowerSnapshot {
        rows: vec![sample_row(
            "t1",
            "Fresh Worker",
            TowerPhaseTone::Active,
            "thinking",
        )],
        inbox_rows: Vec::new(),
        inbox_count: 0,
        attention_count: 0,
        active_count: 1,
        idle_count: 3,
        subagent_count: 0,
        queued_count: 0,
        total_threads: 4,
        hidden_quiet_count: 3,
    };
    let input = TowerViewInput {
        scope_label: "Workspace",
        filter: TowerFilter::Recent,
        selected_row: 0,
        armed_protected_approval: None,
        scroll_y: 0,
        ensure_selected_visible: true,
        borders: Borders::ALL,
        pane_focused: true,
        slot_badge: None,
    };

    let (out, _) = render_buffer_text(112, 12, &snap, &input);
    assert_eq!(out.matches("[Filter: Recent]").count(), 1, "{out}");
    assert!(out.contains("+3 quiet (f: All)"), "{out}");

    let no_hidden = TowerSnapshot {
        hidden_quiet_count: 0,
        ..snap
    };
    let (out_none, _) = render_buffer_text(112, 12, &no_hidden, &input);
    assert!(!out_none.contains("quiet (f: All)"), "{out_none}");

    let empty = TowerSnapshot {
        rows: Vec::new(),
        hidden_quiet_count: 2,
        total_threads: 2,
        idle_count: 2,
        ..TowerSnapshot::default()
    };
    let (empty_out, _) = render_buffer_text(112, 12, &empty, &input);
    assert!(
        empty_out.contains("No recent activity in the last 30m (press f for All)."),
        "{empty_out}"
    );
    assert!(empty_out.contains("+2 quiet (f: All)"), "{empty_out}");
    assert_eq!(
        empty_out.matches("[Filter: Recent]").count(),
        1,
        "{empty_out}"
    );
}
