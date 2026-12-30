use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::model::{ReviewItemId, ThreadId};
use grein_core::{ReviewItem, ReviewItemKind, ReviewItemPriority, ReviewItemStatus, ThreadKind};
use ratatui::backend::TestBackend;
use ratatui::widgets::Borders;
use ratatui::Terminal;

use super::dopamine::{INBOX_NOTIFY_COOLDOWN, MAX_NOTIFIED_INBOX_IDS};
use super::permissions::PermissionUiMeta;
use super::tower_inbox::{TowerInboxRow, TowerRowKey};
use super::tower_rows::{TowerFilter, TowerHitRow, TowerScope, TowerSnapshot};
use super::types::{App, AppAction, PendingPermission, ThreadItem, TuiServices};
use crate::engine_port::{ThreadMeta, TuiEngineEvent};
use crate::features::control_tower::ControlTowerFeature;
use crate::features::{HostEffect, StageFeatureComponent};
use crate::render::tower_pane::{
    render_control_tower_with_snapshot, TowerPaneRenderResult, TowerViewInput,
};
use crate::runner::apply_engine_event;
use crate::terminal::{
    ColorCapability, KeyboardProtocolPolicy, TerminalAdapter, TerminalCapabilities, TerminalEnv,
    TerminalHint, TerminalKind, TerminalProtocolPlan, TerminalSessionOptions,
};
use crate::theme::{ThemePalette, ThemePreset};

struct StubOsc9TerminalAdapter;

impl TerminalAdapter for StubOsc9TerminalAdapter {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Kitty
    }

    fn display_name(&self) -> &'static str {
        "StubOsc99"
    }

    fn matches(&self, _env: &TerminalEnv) -> Option<u8> {
        Some(100)
    }

    fn capabilities(&self, _env: &TerminalEnv) -> TerminalCapabilities {
        TerminalCapabilities {
            color: ColorCapability::TrueColor,
            keyboard_protocol: KeyboardProtocolPolicy::KittyDisambiguate,
            osc52_clipboard: true,
            osc8_hyperlinks: true,
            focus_events: true,
            bracketed_paste: true,
            notes: Vec::new(),
        }
    }

    fn protocol_plan(
        &self,
        _env: &TerminalEnv,
        _opts: &TerminalSessionOptions,
    ) -> TerminalProtocolPlan {
        TerminalProtocolPlan::default()
    }

    fn encode_osc52(&self, payload_b64: &str) -> String {
        format!("\x1b]52;c;{payload_b64}\x07")
    }

    fn encode_notification(&self, title: &str, body: &str) -> Option<String> {
        Some(format!("\x1b]99;i=grein;{title}: {body}\x07"))
    }

    fn diagnostic_hints(&self, _env: &TerminalEnv) -> Vec<TerminalHint> {
        Vec::new()
    }
}

fn make_review_item(
    kind: ReviewItemKind,
    priority: ReviewItemPriority,
    title: &str,
    target: Option<&str>,
    thread_id: Option<ThreadId>,
    workspace_root: Option<&str>,
    updated_at_ms: i64,
) -> ReviewItem {
    ReviewItem {
        id: ReviewItemId::new(),
        kind,
        status: ReviewItemStatus::Pending,
        priority,
        title: title.to_string(),
        summary: format!("Summary for {title}"),
        target: target.map(str::to_string),
        dedupe_key: None,
        workspace_root: workspace_root.map(str::to_string),
        thread_id,
        source_agent: Some("claude".to_string()),
        resolution_note: None,
        created_at_ms: updated_at_ms - 1_000,
        updated_at_ms,
        resolved_at_ms: None,
    }
}

fn app_with_threads_and_inbox(items: Vec<ReviewItem>) -> (App, ThreadId, ThreadId) {
    let tid_a = ThreadId::new();
    let tid_b = ThreadId::new();
    let tid_a_str = tid_a.to_string();
    let tid_b_str = tid_b.to_string();

    let mut app =
        App::with_services(TuiServices::default().with_terminal(Arc::new(StubOsc9TerminalAdapter)));
    app.thread_store.threads = vec![
        ThreadItem {
            id: tid_a_str.clone(),
            title: "Alpha".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: tid_b_str.clone(),
            title: "Beta".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.active_thread_id = tid_a_str.clone();
    app.thread_store.thread_meta.insert(
        tid_a_str.clone(),
        ThreadMeta {
            thread_id: tid_a_str.clone(),
            kind: ThreadKind::Agent,
            workspace_root: Some("/work/alpha".to_string()),
            cwd: Some("/work/alpha".to_string()),
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        tid_b_str.clone(),
        ThreadMeta {
            thread_id: tid_b_str.clone(),
            kind: ThreadKind::Agent,
            workspace_root: Some("/work/beta".to_string()),
            cwd: Some("/work/beta".to_string()),
            ..ThreadMeta::default()
        },
    );
    app.touch_thread_activity(&tid_a_str);
    app.touch_thread_activity(&tid_b_str);
    app.apply_inbox_items_snapshot(items, true);
    (app, tid_a, tid_b)
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn inbox_filter_projects_open_items_with_kind_and_priority_badges() {
    let pr = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "PR #177",
        Some("https://github.com/rira/grein/pull/177"),
        None,
        Some("/work/alpha"),
        2_000,
    );
    let blk = make_review_item(
        ReviewItemKind::Blocker,
        ReviewItemPriority::Critical,
        "Build broken",
        Some("crates/grein-tui/src/lib.rs"),
        None,
        Some("/work/beta"),
        1_000,
    );
    let mut approved = make_review_item(
        ReviewItemKind::Artifact,
        ReviewItemPriority::Normal,
        "Done artifact",
        None,
        None,
        None,
        3_000,
    );
    approved.status = ReviewItemStatus::Approved;
    let dec = make_review_item(
        ReviewItemKind::Decision,
        ReviewItemPriority::Low,
        "Pick port name",
        None,
        None,
        None,
        500,
    );

    let (app, _, _) = app_with_threads_and_inbox(vec![pr, blk, approved, dec]);
    let snap = app.build_current_tower_snapshot(&TowerScope::Workspace, TowerFilter::Inbox);

    assert!(snap.rows.is_empty());
    assert_eq!(snap.inbox_count, 3);
    assert_eq!(snap.inbox_rows.len(), 3);
    assert_eq!(snap.inbox_rows[0].kind_badge(), "[BLK]");
    assert_eq!(snap.inbox_rows[0].priority_badge(), Some("CRIT"));
    assert_eq!(snap.inbox_rows[1].kind_badge(), "[PR]");
    assert_eq!(snap.inbox_rows[1].priority_badge(), Some("HIGH"));
    assert_eq!(snap.inbox_rows[2].kind_badge(), "[DEC]");
    assert_eq!(snap.inbox_rows[2].priority_badge(), None);
}

#[test]
fn colon_tower_inbox_opens_inbox_filter_and_queues_fetch() {
    let (mut app, _, _) = app_with_threads_and_inbox(Vec::new());

    app.execute_tower_command("inbox", false);

    assert_eq!(
        app.interaction.control_tower.as_ref().map(|t| t.filter),
        Some(TowerFilter::Inbox)
    );
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::FetchInboxItems)));
}

#[test]
fn open_key_routes_http_target_to_open_link_action() {
    let item = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "PR #178",
        Some("https://github.com/rira/grein/pull/178"),
        None,
        None,
        2_000,
    );
    let (mut app, _, _) = app_with_threads_and_inbox(vec![item]);
    app.execute_tower_command("inbox", false);
    app.pending_actions.clear();

    assert!(app.handle_key_control_tower(key(KeyCode::Char('o'))));

    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::OpenLink { url } if url == "https://github.com/rira/grein/pull/178"
    )));
}

#[test]
fn open_key_never_passes_local_or_file_target_to_link_opener() {
    let local_item = make_review_item(
        ReviewItemKind::Artifact,
        ReviewItemPriority::Normal,
        "Audit report",
        Some("file:///tmp/report.md"),
        None,
        Some("/work/beta"),
        2_000,
    );
    let (mut app, _, beta_id) = app_with_threads_and_inbox(vec![local_item]);
    app.execute_tower_command("inbox", false);
    app.pending_actions.clear();

    assert!(app.handle_key_control_tower(key(KeyCode::Char('o'))));

    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));
    assert_eq!(app.thread_store.active_thread_id, beta_id.to_string());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("file:///tmp/report.md")));
}

#[test]
fn row_dispatched_a_and_x_handle_inbox_and_preserve_thread_actions() {
    let item_1 = make_review_item(
        ReviewItemKind::Decision,
        ReviewItemPriority::Critical,
        "Ship v1",
        None,
        None,
        None,
        2_000,
    );
    let item_2 = make_review_item(
        ReviewItemKind::Artifact,
        ReviewItemPriority::High,
        "Check notes",
        None,
        None,
        None,
        1_000,
    );
    let item_1_id = item_1.id.to_string();
    let item_2_id = item_2.id.to_string();
    let (mut app, tid_a, _) = app_with_threads_and_inbox(vec![item_1, item_2]);
    let tid_a_str = tid_a.to_string();
    app.push_permission_with_meta(
        PendingPermission {
            request_id: "perm-1".to_string(),
            description: "run cargo test".to_string(),
            thread_id: Some(tid_a_str.clone()),
            tool_name: Some("bash".to_string()),
            options: Vec::new(),
            selected_idx: 0,
        },
        PermissionUiMeta::default(),
    );
    app.open_control_tower(TowerScope::Workspace);
    app.pending_actions.clear();

    assert!(app.handle_key_control_tower(key(KeyCode::Char('a'))));
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::AckInboxItem { id } if id == &item_1_id)));
    assert_eq!(
        app.interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.selected_row_key.as_ref()),
        Some(&TowerRowKey::Inbox(item_2_id.clone()))
    );

    app.pending_actions.clear();
    assert!(app.handle_key_control_tower(key(KeyCode::Char('x'))));
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::DismissInboxItem { id } if id == &item_2_id)));

    app.pending_actions.clear();
    app.expire_tower_selection_grace_for_test();
    assert!(app.handle_key_control_tower(key(KeyCode::Char('a'))));
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::ResolvePermissionDecision(p) if p.request_id == "perm-1")));

    app.pending_actions.clear();
    assert!(app.handle_key_control_tower(key(KeyCode::Char('x'))));
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::CancelTurn { thread_id } if thread_id == &tid_a_str)));
}

#[test]
fn enter_on_inbox_row_jumps_to_thread_or_falls_back_to_workspace() {
    let linked = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::Critical,
        "Linked PR",
        None,
        None,
        Some("/work/beta"),
        3_000,
    );
    let (mut app, _, beta_id) = app_with_threads_and_inbox(vec![linked]);
    app.execute_tower_command("inbox", false);

    assert!(app.handle_key_control_tower(key(KeyCode::Enter)));

    assert_eq!(app.thread_store.active_thread_id, beta_id.to_string());
    assert!(!app.is_control_tower_visible());
}

#[test]
fn feature_component_handles_inbox_intents_and_mouse_click() {
    let item = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "Feature PR",
        Some("https://example.com/pr/9"),
        None,
        None,
        2_000,
    );
    let item_id = item.id.to_string();
    let mut row = TowerInboxRow::from_review_item(&item);
    row.thread_id = Some("t-target".to_string());

    let mut feature = ControlTowerFeature::new();
    feature.set_snapshot(TowerSnapshot {
        inbox_rows: vec![row],
        inbox_count: 1,
        ..TowerSnapshot::default()
    });
    feature.open(TowerScope::Workspace);
    feature.apply_layout(Some(0), 0, vec![TowerHitRow::inbox(5, item_id.clone())]);

    let app = App::new();
    let host = app.host_view();

    let open_out = feature.on_key(key(KeyCode::Char('o')), &host);
    assert!(open_out
        .effects
        .contains(&HostEffect::QueueAction(AppAction::OpenLink {
            url: "https://example.com/pr/9".to_string(),
        })));

    let enter_out = feature.on_key(key(KeyCode::Enter), &host);
    assert!(enter_out
        .effects
        .contains(&HostEffect::SwitchThread("t-target".to_string())));

    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 8,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    let _ = feature.on_mouse(click, &host);
    assert_eq!(
        feature.state().and_then(|s| s.selected_row_key.as_ref()),
        Some(&TowerRowKey::Inbox(item_id.clone()))
    );

    let ack_out = feature.on_key(key(KeyCode::Char('a')), &host);
    assert!(ack_out
        .effects
        .contains(&HostEffect::QueueAction(AppAction::AckInboxItem {
            id: item_id
        })));
    assert_eq!(feature.snapshot().inbox_count, 0);
}

#[test]
fn live_engine_events_update_and_remove_inbox_items() {
    let (mut app, _, _) = app_with_threads_and_inbox(Vec::new());
    let mut item = make_review_item(
        ReviewItemKind::Artifact,
        ReviewItemPriority::High,
        "Diff summary",
        None,
        None,
        None,
        1_000,
    );
    let id = item.id;

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ReviewItemUpdated {
            item: Box::new(item.clone()),
        },
    );
    assert_eq!(app.interaction.inbox_items.len(), 1);
    assert_eq!(app.interaction.inbox_items[0].title, "Diff summary");

    item.title = "Updated diff summary".to_string();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ReviewItemUpdated {
            item: Box::new(item),
        },
    );
    assert_eq!(app.interaction.inbox_items.len(), 1);
    assert_eq!(app.interaction.inbox_items[0].title, "Updated diff summary");

    apply_engine_event(&mut app, TuiEngineEvent::ReviewItemRemoved { item_id: id });
    assert!(app.interaction.inbox_items.is_empty());
}

#[test]
fn notifications_do_not_replay_after_silent_seed_and_enforce_cooldown() {
    let seeded = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "Already open before reconnect",
        None,
        None,
        None,
        1_000,
    );
    let (mut app, _, _) = app_with_threads_and_inbox(vec![seeded.clone()]);
    app.dopamine.desktop_notifications = true;
    app.interaction.terminal_focused = false;
    let t0 = Instant::now();

    assert_eq!(app.maybe_notify_inbox_item_at(&seeded, t0), None);

    let fresh_1 = make_review_item(
        ReviewItemKind::Blocker,
        ReviewItemPriority::Critical,
        "CI red on main",
        None,
        None,
        None,
        2_000,
    );
    let seq1 = app.maybe_notify_inbox_item_at(&fresh_1, t0);
    assert_eq!(
        seq1.as_deref(),
        Some("\x1b]99;i=grein;Grein · Inbox: [BLK] [CRIT] CI red on main\x07")
    );

    let fresh_2 = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::Normal,
        "Second item within cooldown",
        None,
        None,
        None,
        3_000,
    );
    assert_eq!(
        app.maybe_notify_inbox_item_at(&fresh_2, t0 + Duration::from_secs(2)),
        None
    );

    let fresh_3 = make_review_item(
        ReviewItemKind::Decision,
        ReviewItemPriority::High,
        "Third item after cooldown",
        None,
        None,
        None,
        4_000,
    );
    let seq3 = app.maybe_notify_inbox_item_at(&fresh_3, t0 + INBOX_NOTIFY_COOLDOWN);
    assert!(seq3
        .as_deref()
        .is_some_and(|s| s.contains("[DEC] [HIGH] Third item after cooldown")));
}

#[test]
fn notifications_suppress_when_focused_or_disabled() {
    let (mut app, _, _) = app_with_threads_and_inbox(Vec::new());
    let t0 = Instant::now();
    let item_focused = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "While focused",
        None,
        None,
        None,
        1_000,
    );
    app.dopamine.desktop_notifications = true;
    app.interaction.terminal_focused = true;

    assert_eq!(app.maybe_notify_inbox_item_at(&item_focused, t0), None);

    let item_disabled = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "While disabled",
        None,
        None,
        None,
        2_000,
    );
    app.dopamine.desktop_notifications = false;
    app.interaction.terminal_focused = false;

    assert_eq!(app.maybe_notify_inbox_item_at(&item_disabled, t0), None);
}

#[test]
fn renders_inbox_summary_pill_badges_and_contextual_bottom_strip() {
    let blk = make_review_item(
        ReviewItemKind::Blocker,
        ReviewItemPriority::Critical,
        "Fix deploy blocker",
        Some("https://github.com/rira/grein/pull/177"),
        None,
        None,
        2_000,
    );
    let pr = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "Review inbox UI",
        None,
        None,
        None,
        1_500,
    );
    let blk_id = blk.id.to_string();
    let snap = TowerSnapshot {
        inbox_rows: vec![
            TowerInboxRow::from_review_item(&blk),
            TowerInboxRow::from_review_item(&pr),
        ],
        inbox_count: 2,
        ..TowerSnapshot::default()
    };
    let input = TowerViewInput {
        scope_label: "Workspace",
        filter: TowerFilter::Inbox,
        selected_row: 0,
        armed_protected_approval: None,
        scroll_y: 0,
        ensure_selected_visible: true,
        borders: Borders::ALL,
        pane_focused: true,
        slot_badge: None,
    };

    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let mut term = Terminal::new(TestBackend::new(112, 14)).expect("create test terminal");
    let mut res = TowerPaneRenderResult {
        scroll_y: 0,
        max_scroll: 0,
        inner_rect: None,
        hit_map: Vec::new(),
    };
    term.draw(|f| {
        res = render_control_tower_with_snapshot(f, f.area(), &snap, &input, &theme);
    })
    .expect("draw tower snapshot");
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }

    assert!(out.contains("2 inbox"), "{out}");
    assert!(out.contains("[Filter: Inbox]"), "{out}");
    assert!(out.contains("[BLK]"), "{out}");
    assert!(out.contains("CRIT"), "{out}");
    assert!(out.contains("[PR]"), "{out}");
    assert!(out.contains("HIGH"), "{out}");
    assert!(
        out.contains("o open · a ack · x dismiss · Enter jump"),
        "{out}"
    );
    assert_eq!(res.hit_map.len(), 2);
    assert_eq!(res.hit_map[0].key, TowerRowKey::Inbox(blk_id));
}

#[test]
fn open_key_surfaces_sanitized_local_target_when_thread_and_workspace_absent() {
    let local_item = make_review_item(
        ReviewItemKind::Artifact,
        ReviewItemPriority::Normal,
        "Unlinked artifact",
        Some("docs/\x1b[31mplan\nreport.md"),
        None,
        None,
        2_000,
    );
    let (mut app, _, _) = app_with_threads_and_inbox(vec![local_item]);
    app.execute_tower_command("inbox", false);
    app.pending_actions.clear();

    assert!(app.handle_key_control_tower(key(KeyCode::Char('o'))));

    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));
    let notice = app
        .interaction
        .status_notice
        .as_deref()
        .expect("typed notice for local target");
    assert!(notice.contains("Local target:"), "{notice}");
    assert!(notice.contains("report.md"), "{notice}");
    assert!(!notice.contains('\x1b'), "{notice}");
    assert!(!notice.contains('\n'), "{notice}");
}

#[test]
fn notified_inbox_ids_prunes_on_snapshot_and_caps_at_limit() {
    let (mut app, _, _) = app_with_threads_and_inbox(Vec::new());
    app.dopamine.desktop_notifications = false;
    let now = Instant::now();
    for idx in 0..(MAX_NOTIFIED_INBOX_IDS + 25) {
        let item = make_review_item(
            ReviewItemKind::Pr,
            ReviewItemPriority::Normal,
            &format!("Item {idx}"),
            None,
            None,
            None,
            1_000 + idx as i64,
        );
        let _ = app.maybe_notify_inbox_item_at(&item, now);
    }
    assert!(app.dopamine.notified_inbox_ids.len() <= MAX_NOTIFIED_INBOX_IDS);

    let active_only = make_review_item(
        ReviewItemKind::Blocker,
        ReviewItemPriority::Critical,
        "Current open item",
        None,
        None,
        None,
        9_000,
    );
    let active_id = active_only.id.to_string();
    app.apply_inbox_items_snapshot(vec![active_only], true);

    assert_eq!(app.dopamine.notified_inbox_ids.len(), 1);
    assert!(app.dopamine.notified_inbox_ids.contains(&active_id));
}

#[test]
fn feature_component_advances_selection_to_next_open_inbox_row_on_ack_and_dismiss() {
    let first = make_review_item(
        ReviewItemKind::Blocker,
        ReviewItemPriority::Critical,
        "First blocker",
        None,
        None,
        None,
        3_000,
    );
    let second = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "Second PR",
        None,
        None,
        None,
        2_000,
    );
    let third = make_review_item(
        ReviewItemKind::Decision,
        ReviewItemPriority::Normal,
        "Third decision",
        None,
        None,
        None,
        1_000,
    );
    let second_id = second.id.to_string();
    let third_id = third.id.to_string();

    let mut feature = ControlTowerFeature::new();
    feature.set_snapshot(TowerSnapshot {
        inbox_rows: vec![
            TowerInboxRow::from_review_item(&first),
            TowerInboxRow::from_review_item(&second),
            TowerInboxRow::from_review_item(&third),
        ],
        inbox_count: 3,
        ..TowerSnapshot::default()
    });
    feature.open(TowerScope::Workspace);
    let app = App::new();
    let host = app.host_view();

    let _ = feature.on_key(key(KeyCode::Char('a')), &host);
    assert_eq!(
        feature.state().and_then(|s| s.selected_row_key.as_ref()),
        Some(&TowerRowKey::Inbox(second_id))
    );

    let _ = feature.on_key(key(KeyCode::Char('x')), &host);
    assert_eq!(
        feature.state().and_then(|s| s.selected_row_key.as_ref()),
        Some(&TowerRowKey::Inbox(third_id))
    );
}

#[test]
fn feature_component_resolves_workspace_root_and_emits_open_link_notice() {
    let ws_local = make_review_item(
        ReviewItemKind::Artifact,
        ReviewItemPriority::Critical,
        "Workspace local artifact",
        Some("docs/plan.md"),
        None,
        Some("/work/beta/"),
        3_000,
    );
    let http_item = make_review_item(
        ReviewItemKind::Pr,
        ReviewItemPriority::High,
        "Open PR",
        Some("https://github.com/rira/grein/pull/180"),
        None,
        None,
        2_000,
    );

    let mut feature = ControlTowerFeature::new();
    feature.set_thread_cwd("t-beta", "/work/beta");
    feature.set_snapshot(TowerSnapshot {
        inbox_rows: vec![
            TowerInboxRow::from_review_item(&ws_local),
            TowerInboxRow::from_review_item(&http_item),
        ],
        inbox_count: 2,
        ..TowerSnapshot::default()
    });
    feature.open(TowerScope::Workspace);
    let app = App::new();
    let host = app.host_view();

    let enter_out = feature.on_key(key(KeyCode::Enter), &host);
    assert!(enter_out
        .effects
        .contains(&HostEffect::SwitchThread("t-beta".to_string())));

    let local_open = feature.on_key(key(KeyCode::Char('o')), &host);
    assert!(local_open
        .effects
        .contains(&HostEffect::SwitchThread("t-beta".to_string())));
    assert!(local_open.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice { message, .. } if message.contains("docs/plan.md")
    )));

    let _ = feature.on_key(key(KeyCode::Down), &host);
    let http_open = feature.on_key(key(KeyCode::Char('o')), &host);
    assert!(http_open
        .effects
        .contains(&HostEffect::QueueAction(AppAction::OpenLink {
            url: "https://github.com/rira/grein/pull/180".to_string(),
        })));
    assert!(http_open.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice { message, .. } if message == "Opening target link..."
    )));
}
