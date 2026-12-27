use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

use super::{run_with_engine_events_exit, run_with_reader_handle, spawn_key_reader_with};
use crate::app::{App, AppAction, TuiExitReason};
use crate::engine_port::{
    HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use crate::terminal_decoder::ReadNextOutcome;

struct DummyRunnerEngine {
    block_pty_write: bool,
}

#[async_trait::async_trait]
impl TuiEnginePort for DummyRunnerEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Main".to_string(),
                ..HydratedThread::default()
            }],
        })
    }
    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }
    async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
        Ok("f1".to_string())
    }
    async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
        Ok(())
    }
    async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
        Ok(())
    }
    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (_tx, rx) = mpsc::unbounded_channel();
        Ok(rx)
    }
    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(Vec::new())
    }
    async fn pty_write(&self, _thread_id: &str, _bytes: Vec<u8>) -> io::Result<()> {
        if self.block_pty_write {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

#[tokio::test]
async fn runner_propagates_key_reader_errors_and_exits_cleanly_on_eof() {
    let stop = Arc::new(AtomicBool::new(false));
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let err_reader = spawn_key_reader_with(Arc::clone(&stop), key_tx, || {
        Err::<fn(Duration) -> io::Result<ReadNextOutcome>, _>(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "stdin open failed",
        ))
    });
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let engine: Arc<dyn TuiEnginePort> = Arc::new(DummyRunnerEngine {
        block_pty_write: false,
    });
    let res = run_with_reader_handle(
        &mut term,
        App::new(),
        Arc::clone(&engine),
        key_rx,
        None,
        stop,
        err_reader,
    )
    .await;
    assert!(
        res.is_err(),
        "expected reader error to propagate, got {res:?}"
    );
    assert_eq!(res.unwrap_err().kind(), io::ErrorKind::BrokenPipe);

    let stop2 = Arc::new(AtomicBool::new(false));
    let (key_tx2, key_rx2) = mpsc::unbounded_channel();
    let err_reader2 = spawn_key_reader_with(Arc::clone(&stop2), key_tx2, || {
        Ok(|_| Err(io::Error::other("read EIO")))
    });
    let res2 = run_with_reader_handle(
        &mut term,
        App::new(),
        Arc::clone(&engine),
        key_rx2,
        None,
        stop2,
        err_reader2,
    )
    .await;
    assert!(res2.is_err());

    let stop3 = Arc::new(AtomicBool::new(false));
    let (key_tx3, key_rx3) = mpsc::unbounded_channel();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let eof_reader = spawn_key_reader_with(Arc::clone(&stop3), key_tx3, move || {
        let calls_inner = Arc::clone(&calls_ref);
        Ok(move |_| {
            calls_inner.fetch_add(1, Ordering::SeqCst);
            Ok(ReadNextOutcome::Eof)
        })
    });
    let res3 = run_with_reader_handle(
        &mut term,
        App::new(),
        engine,
        key_rx3,
        None,
        stop3,
        eof_reader,
    )
    .await;
    assert_eq!(res3.unwrap(), TuiExitReason::Quit);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn runner_shutdown_bounds_hung_pty_writer_handle_with_timeout() {
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let engine: Arc<dyn TuiEnginePort> = Arc::new(DummyRunnerEngine {
        block_pty_write: true,
    });
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    app.pending_actions.push_back(AppAction::PtyWrite {
        thread_id: "t1".to_string(),
        bytes: b"ls\n".to_vec(),
    });
    drop(key_tx);
    let started = std::time::Instant::now();
    let res = run_with_engine_events_exit(&mut term, app, engine, key_rx).await;
    assert_eq!(res.unwrap(), TuiExitReason::Quit);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown must not hang forever on blocked pty_write: {:?}",
        started.elapsed()
    );
}
