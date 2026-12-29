use crate::status::now_epoch_ms;
use crate::transcript::ASSISTANT_HEADER;

use super::types::App;

pub(crate) fn ensure_paragraph_break(buf: &mut String) {
    if !buf.is_empty() {
        if !buf.ends_with('\n') {
            buf.push('\n');
        }
        if !buf.ends_with("\n\n") {
            buf.push('\n');
        }
    }
}

pub(crate) fn append_stream_chunk_md(app: &mut App, thread_id: &str, is_first: bool, delta: &str) {
    if thread_id == app.thread_store.active_thread_id {
        let old_len = app.thread_store.active_transcript_md.len();
        if is_first {
            ensure_paragraph_break(&mut app.thread_store.active_transcript_md);
            app.thread_store
                .active_transcript_md
                .push_str(ASSISTANT_HEADER);
            app.thread_store.active_transcript_md.push('\n');
        }
        app.thread_store.active_transcript_md.push_str(delta);

        let updated_transcript = !is_first
            && app
                .thread_store
                .thread_transcripts
                .get_mut(thread_id)
                .is_some_and(|existing| {
                    if existing.len() == old_len
                        && existing.as_bytes()
                            == &app.thread_store.active_transcript_md.as_bytes()[..old_len]
                    {
                        existing.push_str(delta);
                        true
                    } else {
                        false
                    }
                });
        if !updated_transcript {
            app.thread_store.thread_transcripts.insert(
                thread_id.to_string(),
                app.thread_store.active_transcript_md.clone(),
            );
        }

        let updated_synced = !is_first
            && app
                .thread_store
                .thread_blocks_synced_md
                .get_mut(thread_id)
                .is_some_and(|synced| {
                    if synced.len() == old_len
                        && synced.as_bytes()
                            == &app.thread_store.active_transcript_md.as_bytes()[..old_len]
                    {
                        synced.push_str(delta);
                        true
                    } else {
                        false
                    }
                });
        if !updated_synced {
            app.thread_store.thread_blocks_synced_md.insert(
                thread_id.to_string(),
                app.thread_store.active_transcript_md.clone(),
            );
        }
    } else {
        let should_push_synced = !is_first
            && match (
                app.thread_store.thread_transcripts.get(thread_id),
                app.thread_store.thread_blocks_synced_md.get(thread_id),
            ) {
                (Some(existing), Some(synced)) => existing == synced,
                _ => false,
            };
        let entry = app
            .thread_store
            .thread_transcripts
            .entry(thread_id.to_string())
            .or_default();
        if is_first {
            ensure_paragraph_break(entry);
            entry.push_str(ASSISTANT_HEADER);
            entry.push('\n');
        }
        entry.push_str(delta);
        if should_push_synced {
            if let Some(synced) = app.thread_store.thread_blocks_synced_md.get_mut(thread_id) {
                synced.push_str(delta);
            }
        } else {
            let cloned = entry.clone();
            app.thread_store
                .thread_blocks_synced_md
                .insert(thread_id.to_string(), cloned);
        }
    }
}

pub fn sync_thread_blocks_md(app: &mut App, thread_id: &str) {
    let md = if thread_id == app.thread_store.active_thread_id {
        app.thread_store.active_transcript_md.clone()
    } else {
        app.thread_store
            .thread_transcripts
            .get(thread_id)
            .cloned()
            .unwrap_or_default()
    };
    app.thread_store
        .thread_blocks_synced_md
        .insert(thread_id.to_string(), md);
}

pub(crate) fn apply_stream_chunk_immediate(app: &mut App, thread_id: String, content: String) {
    if content.is_empty() {
        return;
    }
    app.thread_store.thread_thoughts.remove(&thread_id);
    let now_ms = now_epoch_ms();
    if !app
        .thread_store
        .thread_turn_started_ms
        .contains_key(&thread_id)
    {
        app.thread_store
            .thread_turn_started_ms
            .insert(thread_id.clone(), now_ms);
    }
    app.thread_store.touch_acp_activity_at(&thread_id, now_ms);
    let base_ctx = app
        .thread_store
        .thread_context_usage
        .get(&thread_id)
        .map_or(0, |u| u.used_tokens);
    app.dopamine
        .turn_metrics
        .record_turn_start_ctx(&thread_id, base_ctx);
    if !content.is_empty() {
        app.dopamine
            .turn_metrics
            .record_assistant_output(&thread_id);
    }
    if app
        .thread_store
        .thread_statuses
        .get(&thread_id)
        .map(String::as_str)
        != Some("streaming")
    {
        app.thread_store
            .thread_statuses
            .insert(thread_id.clone(), "streaming".to_string());
    }
    let is_first = !app
        .thread_store
        .streaming_assistant_threads
        .contains(&thread_id)
        && app
            .thread_store
            .streaming_assistant_threads
            .insert(thread_id.clone());
    append_stream_chunk_md(app, &thread_id, is_first, &content);
    if let Some(blocks) = app.thread_store.thread_blocks.get_mut(&thread_id) {
        blocks.append_assistant_chunk(&content);
    } else {
        let mut blocks = crate::transcript::ThreadTranscript::new();
        blocks.append_assistant_chunk(&content);
        app.thread_store
            .thread_blocks
            .insert(thread_id.clone(), blocks);
    }
}

pub(crate) fn flush_thread_stream_reveal(app: &mut App, thread_id: &str) {
    if let Some(remaining) = app.ui_prefs.stream_reveal.flush_thread(thread_id) {
        apply_stream_chunk_immediate(app, thread_id.to_string(), remaining);
    }
}

pub(crate) fn flush_all_stream_reveal(app: &mut App) {
    for (thread_id, remaining) in app.ui_prefs.stream_reveal.flush_all() {
        apply_stream_chunk_immediate(app, thread_id, remaining);
    }
}
