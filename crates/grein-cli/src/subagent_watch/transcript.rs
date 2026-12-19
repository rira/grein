use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use grein_core::port::dto::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
    SubagentTranscriptSnapshot,
};
use serde_json::Value;

use super::parser::child_transcript_path;

pub(super) const TRANSCRIPT_TAIL_MAX_BYTES: u64 = 256 * 1024;
pub(super) const TRANSCRIPT_MAX_ENTRIES: usize = 200;
pub(super) const DETAIL_MAX_LINES: usize = 16;
pub(super) const DETAIL_MAX_CHARS: usize = 1_200;

fn status_label(status: SubagentStatus) -> &'static str {
    match status {
        SubagentStatus::Running => "running",
        SubagentStatus::Completed => "completed",
        SubagentStatus::Failed => "failed",
    }
}

pub(crate) fn cap_entry_detail_chars(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = raw.chars().count();
    if count <= max_chars {
        return raw.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut clipped: String = raw.chars().take(max_chars - 1).collect();
    clipped.push('…');
    clipped
}

pub(crate) fn truncate_detail_preview(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut lines_iter = trimmed.lines();
    let mut kept_lines = Vec::with_capacity(DETAIL_MAX_LINES);
    for _ in 0..DETAIL_MAX_LINES {
        match lines_iter.next() {
            Some(line) => kept_lines.push(line),
            None => break,
        }
    }
    let lines_truncated = lines_iter.next().is_some();
    let mut preview = kept_lines.join("\n");

    let char_count = preview.chars().count();
    if char_count > DETAIL_MAX_CHARS {
        let mut clipped: String = preview.chars().take(DETAIL_MAX_CHARS - 1).collect();
        clipped.push('…');
        return Some(clipped);
    }
    if lines_truncated {
        if char_count + 2 <= DETAIL_MAX_CHARS {
            preview.push_str("\n…");
        } else {
            let mut clipped: String = preview.chars().take(DETAIL_MAX_CHARS - 1).collect();
            clipped.push('…');
            return Some(clipped);
        }
    }
    Some(preview)
}

pub(crate) fn synthesize_transcript_snapshot(
    thread_id: &str,
    snapshot: &SubagentSnapshot,
) -> SubagentTranscriptSnapshot {
    let mut parts = vec![format!("status: {}", status_label(snapshot.status))];
    if let Some(model) = snapshot.model.as_deref().filter(|s| !s.trim().is_empty()) {
        parts.push(format!("model: {}", model.trim()));
    }
    if let Some(activity) = snapshot.activity.as_deref().filter(|s| !s.trim().is_empty()) {
        parts.push(format!("activity: {}", activity.trim()));
    }

    SubagentTranscriptSnapshot {
        thread_id: thread_id.to_string(),
        subagent_id: snapshot.id.clone(),
        role: snapshot.role.clone(),
        agent_type: snapshot.agent_type.clone(),
        model: snapshot.model.clone(),
        status: snapshot.status,
        started_at_ms: snapshot.started_at_ms,
        activity: snapshot.activity.clone(),
        has_rich_log: false, seq: 0,
        entries: vec![SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: format!("Status: {}", status_label(snapshot.status)),
            detail: Some(parts.join(" · ")),
            timestamp_ms: Some(snapshot.started_at_ms),
        }],
        truncated: false,
    }
}

pub(super) async fn load_subagent_transcript(
    brain_root: std::path::PathBuf,
    thread_id: String,
    snapshot: SubagentSnapshot,
    child_conversation_id: Option<String>,
) -> SubagentTranscriptSnapshot {
    tokio::task::spawn_blocking(move || {
        read_subagent_transcript_blocking(
            &brain_root,
            &thread_id,
            &snapshot,
            child_conversation_id.as_deref(),
        )
    })
    .await
    .unwrap_or_else(|_| SubagentTranscriptSnapshot {
        thread_id: String::new(),
        subagent_id: String::new(),
        role: String::new(),
        agent_type: String::new(),
        model: None,
        status: SubagentStatus::Failed,
        started_at_ms: 0,
        activity: None,
        has_rich_log: false, seq: 0,
        entries: Vec::new(),
        truncated: false,
    })
}

pub(super) fn read_subagent_transcript_blocking(
    brain_root: &Path,
    thread_id: &str,
    snapshot: &SubagentSnapshot,
    child_conversation_id: Option<&str>,
) -> SubagentTranscriptSnapshot {
    let Some(cid) = child_conversation_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return synthesize_transcript_snapshot(thread_id, snapshot);
    };
    let path = child_transcript_path(brain_root, cid);
    if !path.is_file() {
        return synthesize_transcript_snapshot(thread_id, snapshot);
    }

    let Ok((lines, exceeded_window)) = read_tail_lines(&path, TRANSCRIPT_TAIL_MAX_BYTES) else {
        return synthesize_transcript_snapshot(thread_id, snapshot);
    };

    let mut entries = Vec::new();
    for line in lines {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        parse_transcript_value_into(&val, &mut entries);
    }

    let exceeded_entries = entries.len() > TRANSCRIPT_MAX_ENTRIES;
    if exceeded_entries {
        let drop_count = entries.len() - TRANSCRIPT_MAX_ENTRIES;
        entries.drain(..drop_count);
    }

    SubagentTranscriptSnapshot {
        thread_id: thread_id.to_string(),
        subagent_id: snapshot.id.clone(),
        role: snapshot.role.clone(),
        agent_type: snapshot.agent_type.clone(),
        model: snapshot.model.clone(),
        status: snapshot.status,
        started_at_ms: snapshot.started_at_ms,
        activity: snapshot.activity.clone(),
        has_rich_log: true, seq: 0,
        entries,
        truncated: exceeded_window || exceeded_entries,
    }
}

fn read_tail_lines(path: &Path, max_bytes: u64) -> std::io::Result<(Vec<String>, bool)> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok((Vec::new(), false));
    }

    let exceeded_window = len > max_bytes;
    let start = len.saturating_sub(max_bytes);
    if start > 0 {
        file.seek(SeekFrom::Start(start))?;
    }

    let cap = (len - start).min(max_bytes) as usize;
    let mut buf = Vec::with_capacity(cap);
    (&file).take(max_bytes).read_to_end(&mut buf)?;

    let slice = if start > 0 {
        match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => &buf[pos + 1..],
            None => &[][..],
        }
    } else {
        &buf[..]
    };

    let text = String::from_utf8_lossy(slice);
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    Ok((lines, exceeded_window))
}

pub(super) fn parse_timestamp_ms(val: &Value) -> Option<u64> {
    for key in ["timestamp_ms", "ts_ms", "ts", "timestamp"] {
        if let Some(v) = val.get(key) {
            if let Some(ms) = v.as_u64() {
                return Some(ms);
            }
            if let Some(s) = v.as_str() {
                if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(s.trim()) {
                    if let Ok(ms) = u64::try_from(parsed.timestamp_millis()) {
                        return Some(ms);
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn format_tool_args_detail(args: Option<&Value>) -> Option<String> {
    let args = args?;
    if args.is_null() {
        return None;
    }
    if let Some(obj) = args.as_object() {
        if obj.is_empty() {
            return None;
        }
        let mut lines = Vec::new();
        for (k, v) in obj {
            let rendered = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            lines.push(format!("{k}: {rendered}"));
        }
        return truncate_detail_preview(&lines.join("\n"));
    }
    if let Some(s) = args.as_str() {
        return truncate_detail_preview(s);
    }
    truncate_detail_preview(&args.to_string())
}

pub(super) fn parse_transcript_value_into(val: &Value, out: &mut Vec<SubagentTranscriptEntry>) {
    let ts = parse_timestamp_ms(val);
    let ty = val.get("type").and_then(Value::as_str).unwrap_or("");
    let status = val.get("status").and_then(Value::as_str).unwrap_or("");

    if let Some(thinking) = val.get("thinking").and_then(Value::as_str) {
        if let Some(detail) = truncate_detail_preview(thinking) {
            out.push(SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Thought,
                title: "Thought".to_string(),
                detail: Some(detail),
                timestamp_ms: ts,
            });
        }
    }

    if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
        for tc in calls {
            let name = tc
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("tool");
            let detail = format_tool_args_detail(tc.get("args"));
            out.push(SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::ToolCall,
                title: name.to_string(),
                detail,
                timestamp_ms: ts,
            });
        }
    } else if let Some(tool_name) = val
        .get("tool_name")
        .or_else(|| val.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let detail = format_tool_args_detail(val.get("args"))
            .or_else(|| {
                val.get("output")
                    .or_else(|| val.get("content"))
                    .and_then(Value::as_str)
                    .and_then(truncate_detail_preview)
            });
        out.push(SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::ToolCall,
            title: tool_name.to_string(),
            detail,
            timestamp_ms: ts,
        });
    }

    let is_error = ty.eq_ignore_ascii_case("ERROR")
        || ty.eq_ignore_ascii_case("FAILED")
        || ty.eq_ignore_ascii_case("TASK_FAILED")
        || status.eq_ignore_ascii_case("ERROR")
        || status.eq_ignore_ascii_case("FAILED");

    if is_error {
        let err_text = val
            .get("error")
            .or_else(|| val.get("content"))
            .or_else(|| val.get("message"))
            .and_then(Value::as_str)
            .and_then(truncate_detail_preview);
        out.push(SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Error,
            title: "Error".to_string(),
            detail: err_text,
            timestamp_ms: ts,
        });
        return;
    }

    let is_terminal_ok = ty.eq_ignore_ascii_case("COMPLETED")
        || ty.eq_ignore_ascii_case("FINAL_RESPONSE")
        || ty.eq_ignore_ascii_case("TURN_COMPLETE")
        || ty.eq_ignore_ascii_case("TASK_COMPLETE");

    let text_field = val
        .get("response")
        .or_else(|| val.get("content"))
        .or_else(|| val.get("text"))
        .or_else(|| val.get("message"))
        .and_then(Value::as_str);

    if let Some(detail) = text_field.and_then(truncate_detail_preview) {
        let (kind, title) = if ty.eq_ignore_ascii_case("SYSTEM_MESSAGE") {
            (SubagentTranscriptEntryKind::Status, "System".to_string())
        } else if is_terminal_ok {
            (SubagentTranscriptEntryKind::Message, "Final Response".to_string())
        } else {
            (SubagentTranscriptEntryKind::Message, "Message".to_string())
        };
        out.push(SubagentTranscriptEntry {
            kind,
            title,
            detail: Some(detail),
            timestamp_ms: ts,
        });
    } else if is_terminal_ok {
        out.push(SubagentTranscriptEntry {
            kind: SubagentTranscriptEntryKind::Status,
            title: "Completed".to_string(),
            detail: None,
            timestamp_ms: ts,
        });
    }
}
