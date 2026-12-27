use super::*;
use crate::app::{App, ThreadItem};
use crate::engine_port::QueuedTurnSummary;
use crate::theme::{ThemePalette, ThemePreset};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn row_text(buf: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
    (0..width)
        .map(|x| buf[(x, y)].symbol().to_string())
        .collect()
}

#[test]
fn queued_strip_height_and_rendering_handles_overflow_attachments_and_pause() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.threads.push(ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    assert_eq!(queued_strip_height(&app, false), 0);

    let items: Vec<QueuedTurnSummary> = (1..=5)
        .map(|i| QueuedTurnSummary {
            queue_id: format!("q-{i}"),
            content: format!("prompt number {i}"),
            attachment_count: if i == 1 { 2 } else { 0 },
            created_at_ms: i as u64,
        })
        .collect();
    app.thread_store
        .thread_queued_turns
        .insert("t-1".to_string(), items);
    app.thread_store
        .thread_queue_paused
        .insert("t-1".to_string());

    // 1 header + 3 visible + 1 overflow = 5 rows
    assert_eq!(queued_strip_height(&app, false), 5);
    assert_eq!(queued_strip_height(&app, true), 0);

    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let area = Rect::new(0, 0, 80, 5);
    let mut terminal = Terminal::new(TestBackend::new(80, 5)).unwrap();
    let mut hit_map_out = None;
    terminal
        .draw(|f| {
            hit_map_out = render_queued_strip_with_theme(f, area, &app, "t-1", &theme);
        })
        .unwrap();

    let hit_map = hit_map_out.as_ref().expect("hit map present");
    assert_eq!(hit_map.items.len(), 3);
    assert_eq!(hit_map.items[0].queue_id, "q-1");
    assert_eq!(hit_map.items[2].queue_id, "q-3");
    let resume_rect = hit_map.resume_rect.expect("resume_rect present");

    let buf = terminal.backend().buffer();
    let r0 = row_text(buf, 0, 80);
    let r1 = row_text(buf, 1, 80);
    let r4 = row_text(buf, 4, 80);
    assert!(r0.contains("Queued (5 · paused"), "r0: {r0}");
    assert!(r0.contains("[Resume]"), "r0: {r0}");
    assert_eq!(resume_rect.y, 0);
    assert!(r1.contains("[1] [2 imgs] prompt number 1"), "r1: {r1}");
    assert!(r4.contains("+2 more queued"), "r4: {r4}");

    assert!(app.begin_edit_queued_prompt("t-1", "q-2"));
    terminal
        .draw(|f| {
            hit_map_out = render_queued_strip_with_theme(f, area, &app, "t-1", &theme);
        })
        .unwrap();
    let r2 = row_text(terminal.backend().buffer(), 2, 80);
    assert!(
        r2.contains("editing"),
        "editing row should show indicator: {r2}"
    );
}
