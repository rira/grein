use crate::engine_port::{
    SubagentTranscriptEntry, SubagentTranscriptEntryKind, SubagentTranscriptSnapshot,
};

const MAX_SUBAGENT_TRANSCRIPT_ENTRIES: usize = 200;
const MAX_COALESCED_DETAIL_CHARS: usize = 4_000;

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
