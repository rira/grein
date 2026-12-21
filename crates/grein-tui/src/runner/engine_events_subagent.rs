use crate::app::App;
use crate::engine_port::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
    SubagentTranscriptSnapshot,
};

const MAX_SUBAGENT_TRANSCRIPT_ENTRIES: usize = 200;
const MAX_COALESCED_DETAIL_CHARS: usize = 4_000;
const MAX_PENDING_SUBAGENT_DELTAS: usize = 500;

fn accept_subagent_seq(
    app: &mut App,
    key: &(String, String),
    seq: u64,
    replace: bool,
) -> bool {
    if let Some(&prev_seq) = app.interaction.subagent_transcript_seqs.get(key) {
        let is_reset = seq == 0 && replace;
        if seq <= prev_seq && !is_reset {
            return false;
        }
    }
    app.interaction
        .subagent_transcript_seqs
        .insert(key.clone(), seq);
    let gen = app
        .interaction
        .subagent_transcript_generations
        .entry(key.clone())
        .or_insert(0);
    *gen = gen.wrapping_add(1);
    true
}

fn find_subagent_meta<'a>(
    app: &'a App,
    thread_id: &str,
    subagent_id: &str,
) -> Option<&'a SubagentSnapshot> {
    app.thread_store
        .thread_subagents
        .get(thread_id)
        .and_then(|list| list.iter().find(|s| s.id == subagent_id))
}

fn sync_snapshot_metadata(snap: &mut SubagentTranscriptSnapshot, meta: &SubagentSnapshot) {
    snap.role = meta.role.clone();
    snap.agent_type = meta.agent_type.clone();
    snap.model = meta.model.clone();
    snap.status = meta.status;
    if meta.started_at_ms > 0 {
        snap.started_at_ms = meta.started_at_ms;
    }
    if meta.completed_at_ms.is_some() {
        snap.completed_at_ms = meta.completed_at_ms;
    }
    snap.activity = meta.activity.clone();
}

fn make_snapshot_from_meta(
    thread_id: &str,
    subagent_id: &str,
    meta: Option<&SubagentSnapshot>,
) -> SubagentTranscriptSnapshot {
    match meta {
        Some(m) => SubagentTranscriptSnapshot {
            thread_id: thread_id.to_string(),
            subagent_id: subagent_id.to_string(),
            role: m.role.clone(),
            agent_type: m.agent_type.clone(),
            model: m.model.clone(),
            status: m.status,
            started_at_ms: m.started_at_ms,
            completed_at_ms: m.completed_at_ms,
            activity: m.activity.clone(),
            has_rich_log: false,
            seq: 0,
            entries: Vec::new(),
            truncated: false,
        },
        None => SubagentTranscriptSnapshot {
            thread_id: thread_id.to_string(),
            subagent_id: subagent_id.to_string(),
            role: "subagent".to_string(),
            agent_type: "subagent".to_string(),
            model: None,
            status: SubagentStatus::Running,
            started_at_ms: 0,
            completed_at_ms: None,
            activity: None,
            has_rich_log: false,
            seq: 0,
            entries: Vec::new(),
            truncated: false,
        },
    }
}

fn try_coalesce_entry(
    last: &mut SubagentTranscriptEntry,
    incoming: &SubagentTranscriptEntry,
) -> bool {
    let streamable = matches!(
        incoming.kind,
        SubagentTranscriptEntryKind::Message | SubagentTranscriptEntryKind::Thought
    );
    if !streamable || last.kind != incoming.kind || last.title != incoming.title {
        return false;
    }
    match (&mut last.detail, &incoming.detail) {
        (Some(prev), Some(next)) => {
            if prev.chars().count() + next.chars().count() > MAX_COALESCED_DETAIL_CHARS {
                return false;
            }
            prev.push_str(next);
            last.timestamp_ms = incoming.timestamp_ms.or(last.timestamp_ms);
            true
        }
        (None, Some(next)) => {
            last.detail = Some(next.clone());
            last.timestamp_ms = incoming.timestamp_ms.or(last.timestamp_ms);
            true
        }
        (None, None) => {
            last.timestamp_ms = incoming.timestamp_ms.or(last.timestamp_ms);
            true
        }
        (Some(_), None) => false,
    }
}

fn cap_transcript_entries(snap: &mut SubagentTranscriptSnapshot) {
    if snap.entries.len() > MAX_SUBAGENT_TRANSCRIPT_ENTRIES {
        let drop_count = snap.entries.len() - MAX_SUBAGENT_TRANSCRIPT_ENTRIES;
        snap.entries.drain(..drop_count);
        snap.truncated = true;
    }
}

pub(crate) fn merge_entries_into_snapshot(
    snap: &mut SubagentTranscriptSnapshot,
    seq: u64,
    entries: Vec<SubagentTranscriptEntry>,
    replace: bool,
    has_rich_log: bool,
) {
    if replace {
        snap.has_rich_log = has_rich_log;
        snap.entries = entries;
        snap.truncated = false;
    } else {
        snap.has_rich_log |= has_rich_log;
        for entry in entries {
            if let Some(last) = snap.entries.last_mut() {
                if try_coalesce_entry(last, &entry) {
                    continue;
                }
            }
            snap.entries.push(entry);
        }
    }
    snap.seq = seq.max(snap.seq);
    cap_transcript_entries(snap);
}

pub fn apply_subagent_transcript_updated(
    app: &mut App,
    thread_id: &str,
    subagent_id: &str,
    seq: u64,
    entries: Vec<SubagentTranscriptEntry>,
    replace: bool,
    has_rich_log: bool,
) {
    let key = (thread_id.to_string(), subagent_id.to_string());
    if !accept_subagent_seq(app, &key, seq, replace) {
        return;
    }

    let is_inspected = app
        .interaction
        .inspected_subagent
        .as_ref()
        .is_some_and(|(t, s)| t == thread_id && s == subagent_id);
    if !is_inspected {
        return;
    }

    let meta_snapshot = find_subagent_meta(app, thread_id, subagent_id).cloned();
    let needs_authoritative_base =
        app.interaction.inspected_subagent_snapshot.is_none() || app.interaction.subagent_snapshot_is_provisional;
    if replace {
        app.interaction.subagent_pending_deltas.remove(&key);
        app.interaction.subagent_snapshot_is_provisional = false;
    } else if needs_authoritative_base {
        app.interaction.subagent_snapshot_is_provisional = true;
        let pending = app
            .interaction
            .subagent_pending_deltas
            .entry(key.clone())
            .or_default();
        pending.push((seq, entries.clone(), has_rich_log));
        if pending.len() > MAX_PENDING_SUBAGENT_DELTAS {
            let overflow = pending.len() - MAX_PENDING_SUBAGENT_DELTAS;
            pending.drain(..overflow);
        }
    }

    let mut snap = match app.interaction.inspected_subagent_snapshot.take() {
        Some(mut existing)
            if existing.thread_id == thread_id && existing.subagent_id == subagent_id =>
        {
            if let Some(ref meta) = meta_snapshot {
                sync_snapshot_metadata(&mut existing, meta);
            }
            existing
        }
        _ => make_snapshot_from_meta(thread_id, subagent_id, meta_snapshot.as_ref()),
    };

    if replace {
        snap.seq = seq;
    }
    merge_entries_into_snapshot(&mut snap, seq, entries, replace, has_rich_log);

    app.interaction.inspected_subagent_snapshot = Some(snap);
    let max_scroll = app.interaction.subagent_inspector_scroll.max_scroll;
    app.interaction
        .subagent_inspector_scroll
        .apply_max_scroll(max_scroll);
}
