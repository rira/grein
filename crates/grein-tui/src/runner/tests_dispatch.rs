use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::sync::mpsc;

use super::dispatch::{poll_metadata_for_stream_state, RunnerLocalEvent};
use crate::app::{App, ThreadItem};
use crate::engine_port::{HydratedSession, ThreadMeta, TuiEngineEvent, TuiEnginePort};
use crate::runner::apply_engine_event;

struct CountingMetaEngine {
    calls: Arc<AtomicUsize>,
    meta: Vec<ThreadMeta>,
}

#[async_trait::async_trait]
impl TuiEnginePort for CountingMetaEngine {
    async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
        unimplemented!()
    }
    async fn send_turn(&self, _: &str, _: &str) -> std::io::Result<()> {
        unimplemented!()
    }
    async fn fork_thread(&self, _: &str, _: &str) -> std::io::Result<String> {
        unimplemented!()
    }
    async fn merge_thread(&self, _: &str, _: &str) -> std::io::Result<()> {
        unimplemented!()
    }
    async fn resolve_permission(&self, _: &str, _: bool) -> std::io::Result<()> {
        unimplemented!()
    }
    async fn subscribe_events(&self) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        Ok(mpsc::unbounded_channel().1)
    }
    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.meta.clone())
    }
}

fn item(id: &str) -> ThreadItem {
    ThreadItem {
        id: id.to_string(),
        title: id.to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }
}

#[tokio::test]
async fn poll_metadata_for_stream_state_skips_when_connected_and_polls_when_disconnected() {
    let calls = Arc::new(AtomicUsize::new(0));
    let engine = CountingMetaEngine {
        calls: Arc::clone(&calls),
        meta: vec![ThreadMeta {
            thread_id: "r1".to_string(),
            ..ThreadMeta::default()
        }],
    };
    let (tx, mut rx) = mpsc::unbounded_channel();

    poll_metadata_for_stream_state(&engine, &tx, true).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(rx.try_recv().is_err());

    poll_metadata_for_stream_state(&engine, &tx, false).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        rx.try_recv(),
        Ok(RunnerLocalEvent::Engine(TuiEngineEvent::ThreadMetadataUpdated { ref meta }))
            if meta.len() == 1 && meta[0].thread_id == "r1"
    ));
}

#[test]
fn thread_metadata_updated_prunes_orphans_rebuilds_index_and_ignores_empty_meta() {
    let mut app = App::default();
    app.thread_store
        .replace_threads(vec![item("r1"), item("c1"), item("c2")]);
    app.thread_store
        .authoritative_meta_ids
        .extend(["r1", "c1", "c2"].into_iter().map(str::to_string));
    app.thread_store.active_thread_id = "c1".to_string();
    app.thread_store
        .thread_drafts
        .insert("r1".to_string(), "keep".to_string());
    app.thread_store
        .thread_transcripts
        .insert("r1".to_string(), "hello".to_string());

    app.thread_store.thread_meta.insert(
        "r1".to_string(),
        ThreadMeta {
            thread_id: "r1".to_string(),
            kind: grein_core::ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated { meta: Vec::new() },
    );
    assert_eq!(app.thread_store.threads.len(), 3);
    assert!(app.thread_store.thread_meta.contains_key("r1"));

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "r1".to_string(),
                kind: grein_core::ThreadKind::Agent,
                ..ThreadMeta::default()
            }],
        },
    );
    assert_eq!(
        app.thread_store
            .threads
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec!["r1"]
    );
    assert_eq!(app.thread_store.thread_index.get("r1"), Some(&0));
    assert!(!app.thread_store.contains_thread("c1"));
    assert!(!app.thread_store.contains_thread("c2"));
    assert_eq!(app.thread_store.active_thread_id, "r1");
    assert_eq!(app.composer.input_buffer, "keep");
    assert_eq!(app.thread_store.active_transcript_md, "hello");
}
