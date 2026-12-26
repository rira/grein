use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use lru::LruCache;
use ratatui::backend::TestBackend;
use ratatui::widgets::Borders;
use ratatui::Terminal;

use super::subagent_pane::{
    build_subagent_wrapped_cached_in, render_subagent_inspector_pane, ResolvedSubagentView,
    SubagentPaneOptions, SUBAGENT_BODY_CACHE_CAPACITY,
};
use crate::app::App;
use crate::engine_port::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
    SubagentTranscriptSnapshot,
};
use crate::theme::ThemePalette;

fn render_pane_text(
    app: &App,
    width: u16,
    height: u16,
    slot_badge: Option<&str>,
) -> (String, usize, usize) {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    let theme = app.ui_prefs.theme_palette.clone();
    let (parent_id, sa_id) = app.interaction.inspected_subagent.as_ref().unwrap();
    let mut res_scroll = 0usize;
    let mut res_max = 0usize;
    term.draw(|f| {
        let res = render_subagent_inspector_pane(
            f,
            f.area(),
            app,
            &theme,
            SubagentPaneOptions {
                parent_thread_id: parent_id,
                subagent_id: sa_id,
                borders: Borders::ALL,
                pane_focused: true,
                selection_active: false,
                slot_id: None,
                slot_badge,
                capture_lines: false,
            },
        );
        res_scroll = res.scroll_y;
        res_max = res.max_scroll;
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
    (out, res_scroll, res_max)
}

fn mk_entry(
    kind: SubagentTranscriptEntryKind,
    title: &str,
    detail: Option<&str>,
) -> SubagentTranscriptEntry {
    SubagentTranscriptEntry {
        kind,
        title: title.to_string(),
        detail: detail.map(str::to_string),
        timestamp_ms: None,
    }
}

#[test]
fn renders_rich_log_entries_truncated_banner_and_header_without_emoji() {
    let mut app = App::new();
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![SubagentSnapshot {
            id: "sa-1".to_string(),
            role: "Explorer".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            activity: Some("reading".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 0,
            completed_at_ms: None,
        }],
    );
    app.inspect_subagent("a1", "sa-1");
    app.apply_subagent_transcript_loaded(
        "a1",
        "sa-1",
        Some(SubagentTranscriptSnapshot {
            thread_id: "a1".to_string(),
            subagent_id: "sa-1".to_string(),
            role: "Explorer".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 0,
            completed_at_ms: None,
            activity: Some("reading".to_string()),
            has_rich_log: true,
            seq: 0,
            truncated: true,
            entries: vec![
                mk_entry(
                    SubagentTranscriptEntryKind::Thought,
                    "Checking module layout",
                    None,
                ),
                mk_entry(
                    SubagentTranscriptEntryKind::ToolCall,
                    "read_file",
                    Some("src/main.rs"),
                ),
                mk_entry(
                    SubagentTranscriptEntryKind::Message,
                    "Found entry point",
                    None,
                ),
                mk_entry(
                    SubagentTranscriptEntryKind::Error,
                    "Permission denied",
                    None,
                ),
                mk_entry(SubagentTranscriptEntryKind::Status, "Retrying", None),
            ],
        }),
    );

    let (out, _, _) = render_pane_text(&app, 110, 24, Some("Stage"));
    assert!(
        out.contains("Stage · ◈ Explorer · sonnet · 0s · ● running · READ-ONLY"),
        "{out}"
    );
    assert!(out.contains("showing most recent entries"), "{out}");
    assert!(out.contains("thought · Checking module layout"), "{out}");
    assert!(out.contains("tool · read_file"), "{out}");
    assert!(out.contains("src/main.rs"), "{out}");
    assert!(out.contains("msg · Found entry point"), "{out}");
    assert!(out.contains("✗ error · Permission denied"), "{out}");
    assert!(out.contains("● status · Retrying"), "{out}");
    assert!(!out.contains('\u{2716}'));
    assert!(!out.contains('\u{2699}'));
}

#[test]
fn renders_fallback_card_when_has_rich_log_is_false() {
    let mut app = App::new();
    app.inspect_subagent("a1", "sa-2");
    app.apply_subagent_transcript_loaded(
        "a1",
        "sa-2",
        Some(SubagentTranscriptSnapshot {
            thread_id: "a1".to_string(),
            subagent_id: "sa-2".to_string(),
            role: "Worker".to_string(),
            agent_type: "codex".to_string(),
            model: None,
            status: SubagentStatus::Failed,
            started_at_ms: 0,
            completed_at_ms: None,
            activity: Some("build failed".to_string()),
            has_rich_log: false,
            seq: 0,
            truncated: false,
            entries: Vec::new(),
        }),
    );

    let (out, _, _) = render_pane_text(&app, 100, 16, None);
    assert!(
        out.contains("◈ Worker · default · ✗ failed · READ-ONLY"),
        "{out}"
    );
    assert!(out.contains("Role:     Worker"), "{out}");
    assert!(out.contains("Type:     codex"), "{out}");
    assert!(out.contains("Model:    default"), "{out}");
    assert!(out.contains("Status:   ✗ failed"), "{out}");
    assert!(!out.contains("Elapsed:"), "{out}");
    assert!(out.contains("Activity: build failed"), "{out}");
    assert!(out.contains("aren't exposed by this provider"), "{out}");
    assert!(!out.contains('\u{2716}'));
    assert!(!out.contains('\u{2699}'));
}

#[test]
fn populates_link_ranges_for_markdown_and_bare_urls_in_subagent_entries() {
    let mut app = App::new();
    app.inspect_subagent("a1", "sa-links");
    app.apply_subagent_transcript_loaded(
        "a1",
        "sa-links",
        Some(SubagentTranscriptSnapshot {
            thread_id: "a1".to_string(),
            subagent_id: "sa-links".to_string(),
            role: "Researcher".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Completed,
            started_at_ms: 0,
            completed_at_ms: None,
            activity: None,
            has_rich_log: true,
            seq: 1,
            truncated: false,
            entries: vec![mk_entry(
                SubagentTranscriptEntryKind::Message,
                "Read [Grein](https://grein.dev)",
                Some("Also check https://example.org/docs/page"),
            )],
        }),
    );

    let mut term = Terminal::new(TestBackend::new(40, 14)).unwrap();
    let theme = app.ui_prefs.theme_palette.clone();
    let mut captured_lines = Arc::new(Vec::new());
    let mut captured_meta = Arc::new(Vec::new());
    term.draw(|f| {
        let res = render_subagent_inspector_pane(
            f,
            f.area(),
            &app,
            &theme,
            SubagentPaneOptions {
                parent_thread_id: "a1",
                subagent_id: "sa-links",
                borders: Borders::ALL,
                pane_focused: true,
                selection_active: false,
                slot_id: None,
                slot_badge: None,
                capture_lines: true,
            },
        );
        captured_lines = res.lines;
        captured_meta = res.meta;
    })
    .unwrap();

    let plain_lines: Vec<String> = captured_lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    let title_idx = plain_lines
        .iter()
        .position(|l| l.contains("Grein"))
        .expect("title line missing");
    let grein_col = plain_lines[title_idx].find("Grein").unwrap();
    assert_eq!(
        captured_meta[title_idx].link_at(grein_col),
        Some("https://grein.dev")
    );
    assert_eq!(captured_meta[title_idx].link_at(0), None);

    let detail_idx = plain_lines
        .iter()
        .position(|l| l.contains("https://example.org"))
        .expect("detail bare URL line missing");
    let url_col = plain_lines[detail_idx].find("https://").unwrap();
    assert_eq!(
        captured_meta[detail_idx].link_at(url_col),
        Some("https://example.org/docs/page")
    );
}

#[test]
fn freezes_elapsed_timer_for_terminal_subagent_with_completed_at_ms() {
    let mut app = App::new();
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        vec![SubagentSnapshot {
            id: "sa-done".to_string(),
            role: "Verifier".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            activity: Some("verified".to_string()),
            status: SubagentStatus::Completed,
            started_at_ms: 10_000,
            completed_at_ms: Some(75_000),
        }],
    );
    app.inspect_subagent("a1", "sa-done");

    let (out, _, _) = render_pane_text(&app, 100, 16, None);
    assert!(
        out.contains("◈ Verifier · sonnet · 1m 05s · ✓ done · READ-ONLY"),
        "{out}"
    );
    assert!(out.contains("Elapsed:  1m 05s"), "{out}");
}

#[test]
fn subagent_body_cache_ignores_elapsed_for_rich_logs_and_invalidates_on_change() {
    let cache = Mutex::new(LruCache::new(
        NonZeroUsize::new(SUBAGENT_BODY_CACHE_CAPACITY).unwrap(),
    ));
    let theme = ThemePalette::default();
    let snap = SubagentTranscriptSnapshot {
        thread_id: "a1".to_string(),
        subagent_id: "sa-cache".to_string(),
        role: "Worker".to_string(),
        agent_type: "research".to_string(),
        model: Some("sonnet".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 0,
        completed_at_ms: None,
        activity: None,
        has_rich_log: true,
        seq: 1,
        truncated: false,
        entries: vec![mk_entry(
            SubagentTranscriptEntryKind::Message,
            "Working",
            Some("```rust\nlet n = 42;\n```"),
        )],
    };
    let view = ResolvedSubagentView {
        role: "Worker",
        agent_type: "research",
        model: "sonnet",
        status: SubagentStatus::Running,
        started_at_ms: 0,
        completed_at_ms: None,
        activity: None,
        snapshot: Some(&snap),
    };
    let (l1, m1) = build_subagent_wrapped_cached_in(&cache, &view, Some("1s"), 60, &theme);
    let (l2, m2) = build_subagent_wrapped_cached_in(&cache, &view, Some("2s"), 60, &theme);
    assert!(Arc::ptr_eq(&l1, &l2));
    assert!(Arc::ptr_eq(&m1, &m2));

    let (l3, _) = build_subagent_wrapped_cached_in(&cache, &view, Some("2s"), 40, &theme);
    assert!(!Arc::ptr_eq(&l1, &l3));
}
