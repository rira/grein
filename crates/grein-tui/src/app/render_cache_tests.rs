use super::*;
use crate::app::ThreadItem;
use crate::engine_port::TuiEngineEvent;
use crate::render::{build_transcript_wrapped_lines_with_meta, render_app_mut_with_color_support};
use crate::runner::{apply_engine_event, sync_thread_blocks_md};
use crate::transcript::{ThreadTranscript, UserTurnStatus};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn seed_streaming_app() -> App {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.push_thread(ThreadItem {
        id: "t1".to_string(),
        title: "Stream".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    let mut blocks = ThreadTranscript::new();
    blocks.push_user_with_status("Show a summary", None, UserTurnStatus::Completed);
    blocks.blocks.push(TranscriptBlock::ToolCall {
        id: Some("c1".to_string()),
        tool_name: "read".to_string(),
        summary: Some("src/main.rs".to_string()),
        output: "fn main() {}\nprintln!(\"ok\");\n".to_string(),
        completed: true,
        is_error: false,
        collapsed: true,
        started_at_ms: Some(1_000),
        completed_at_ms: Some(1_500),
        live_status: None,
    });
    app.thread_store.active_transcript_md = "# User: Show a summary\n\n".to_string();
    app.thread_store.thread_transcripts.insert(
        "t1".to_string(),
        app.thread_store.active_transcript_md.clone(),
    );
    app.thread_store
        .thread_blocks
        .insert("t1".to_string(), blocks);
    sync_thread_blocks_md(&mut app, "t1");
    app
}

#[test]
fn stream_chunks_reuse_prefix_cache_and_match_full_render() {
    let backend = TestBackend::new(100, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = seed_streaming_app();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "t1".to_string(),
            content: "First part ".to_string(),
        },
    );
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();
    assert_eq!(app.render_cache.misses(), 1);
    assert_eq!(app.render_cache.prefix_hits(), 0);

    let width = app.current_transcript_inner_width();
    let (expected_lines, expected_meta) =
        build_transcript_wrapped_lines_with_meta(&app, "t1", width);
    assert_eq!(*app.interaction.last_rendered_lines, expected_lines);
    assert_eq!(*app.interaction.last_rendered_meta, expected_meta);

    let prefix_ptr_before = Arc::as_ptr(
        &app.render_cache
            .entries
            .get("t1")
            .expect("cache entry")
            .prefix_lines,
    );

    for chunk in [
        "with **bold** ",
        "and - item one\n- item two\n",
        "tail end.",
    ] {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::StreamChunk {
                thread_id: "t1".to_string(),
                content: chunk.to_string(),
            },
        );
        assert_eq!(
            app.thread_store.active_transcript_md,
            app.thread_store.thread_transcripts["t1"]
        );
        assert_eq!(
            app.thread_store.active_transcript_md,
            app.thread_store.thread_blocks_synced_md["t1"]
        );
        assert!(app.has_synchronized_blocks("t1", &app.thread_store.active_transcript_md));
        terminal
            .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
            .unwrap();
    }

    assert!(app.render_cache.prefix_hits() >= 3);
    let prefix_ptr_after = Arc::as_ptr(
        &app.render_cache
            .entries
            .get("t1")
            .expect("cache entry")
            .prefix_lines,
    );
    assert_eq!(prefix_ptr_before, prefix_ptr_after);

    let (expected_lines, expected_meta) =
        build_transcript_wrapped_lines_with_meta(&app, "t1", width);
    assert_eq!(*app.interaction.last_rendered_lines, expected_lines);
    assert_eq!(*app.interaction.last_rendered_meta, expected_meta);
}

#[test]
fn earlier_block_mutation_invalidates_prefix_cache() {
    let backend = TestBackend::new(100, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = seed_streaming_app();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "t1".to_string(),
            content: "Hello".to_string(),
        },
    );
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();

    let prefix_hits_before = app.render_cache.prefix_hits();
    let misses_before = app.render_cache.misses();
    if let Some(TranscriptBlock::ToolCall { collapsed, .. }) = app
        .thread_store
        .thread_blocks
        .get_mut("t1")
        .and_then(|b| b.blocks.get_mut(1))
    {
        *collapsed = false;
    }
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();

    assert_eq!(app.render_cache.prefix_hits(), prefix_hits_before);
    assert_eq!(app.render_cache.misses(), misses_before + 1);

    let width = app.current_transcript_inner_width();
    let (expected_lines, expected_meta) =
        build_transcript_wrapped_lines_with_meta(&app, "t1", width);
    assert_eq!(*app.interaction.last_rendered_lines, expected_lines);
    assert_eq!(*app.interaction.last_rendered_meta, expected_meta);
}

#[test]
fn thought_chunk_and_spinner_ticks_hit_full_cache() {
    let backend = TestBackend::new(100, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = seed_streaming_app();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "t1".to_string(),
            content: "Stable response".to_string(),
        },
    );
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();
    let hits_before = app.render_cache.hits();
    let misses_before = app.render_cache.misses();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThoughtChunk {
            thread_id: "t1".to_string(),
            content: "thinking...".to_string(),
        },
    );
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();
    app.tick_count = app.tick_count.wrapping_add(1);
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();

    assert_eq!(app.render_cache.hits(), hits_before + 2);
    assert_eq!(app.render_cache.misses(), misses_before);
}

#[test]
fn collapsed_tool_pair_skips_prefix_split_and_matches_full_render() {
    let backend = TestBackend::new(100, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = seed_streaming_app();
    app.thread_store
        .thread_blocks
        .get_mut("t1")
        .unwrap()
        .blocks
        .push(TranscriptBlock::ToolCall {
            id: Some("c2".to_string()),
            tool_name: "grep".to_string(),
            summary: Some("needle".to_string()),
            output: "line 1\n".to_string(),
            completed: true,
            is_error: false,
            collapsed: true,
            started_at_ms: Some(1_600),
            completed_at_ms: Some(1_900),
            live_status: None,
        });
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();

    assert_eq!(app.render_cache.prefix_hits(), 0);
    let width = app.current_transcript_inner_width();
    let (expected_lines, expected_meta) =
        build_transcript_wrapped_lines_with_meta(&app, "t1", width);
    assert_eq!(*app.interaction.last_rendered_lines, expected_lines);
    assert_eq!(*app.interaction.last_rendered_meta, expected_meta);
}

#[test]
fn non_active_thread_stream_chunks_stay_synced() {
    let mut app = seed_streaming_app();
    app.thread_store.push_thread(ThreadItem {
        id: "t2".to_string(),
        title: "Background".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    for chunk in ["alpha ", "beta ", "gamma"] {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::StreamChunk {
                thread_id: "t2".to_string(),
                content: chunk.to_string(),
            },
        );
    }
    let md = app.thread_store.thread_transcripts["t2"].as_str();
    assert_eq!(md, app.thread_store.thread_blocks_synced_md["t2"].as_str());
    assert!(app.has_synchronized_blocks("t2", md));
}

#[test]
fn search_highlight_reuses_base_lines_arc_and_highlights_visible_match() {
    let backend = TestBackend::new(100, 20);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = seed_streaming_app();
    let body = (0..40)
        .map(|i| {
            if i == 38 {
                format!("line {i} needle match")
            } else {
                format!("line {i} filler")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "t1".to_string(),
            content: body,
        },
    );
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();
    let base_before = Arc::clone(&app.interaction.last_rendered_lines);
    let plain_buffer = terminal.backend().buffer().clone();

    app.interaction
        .transcript_search
        .open(SearchDirection::Forward);
    app.interaction.transcript_search.query = "needle".to_string();
    app.interaction.transcript_search.confirm();
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, true))
        .unwrap();

    assert!(Arc::ptr_eq(
        &base_before,
        &app.interaction.last_rendered_lines
    ));
    assert_eq!(app.interaction.transcript_search.matches.len(), 1);
    assert_ne!(terminal.backend().buffer(), &plain_buffer);
}
