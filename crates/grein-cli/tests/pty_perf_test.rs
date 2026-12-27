use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use grein_cli::bootstrap::open_engine;
use grein_cli::daemon::{run_daemon_with_engine, run_daemon_with_socket_and_db};
use grein_cli::engine::{
    EngineEventPort, GreinEngine, TerminalPtyUseCasePort, ThreadUseCasePort, UnixSocketEngineClient,
};
use grein_core::port::dto::{EngineStreamEvent, PtyCell, PtyColor, PtyScreenSnapshot};
use tokio::net::UnixStream;
use tokio::time::timeout;

async fn wait_for_socket_ready(socket_path: &Path) {
    for _ in 0..100 {
        if socket_path.exists() && UnixStream::connect(socket_path).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "daemon socket did not become ready: {}",
        socket_path.display()
    );
}

#[tokio::test]
async fn test_daemon_persistent_pty_write_socket_and_restart_recovery() {
    let temp = tempfile::tempdir().expect("tempdir");
    let socket_path = temp.path().join("pty_perf.sock");
    let db_path = temp.path().join("pty_perf.db");

    let sock_1 = socket_path.clone();
    let engine_1 = Arc::new(open_engine(&db_path).expect("open engine 1"));
    let dyn_engine_1: Arc<dyn GreinEngine> = Arc::clone(&engine_1) as Arc<dyn GreinEngine>;
    let server_1 = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_1, dyn_engine_1).await;
    });
    wait_for_socket_ready(&socket_path).await;

    let client = UnixSocketEngineClient::connect(&socket_path)
        .await
        .expect("connect UnixSocketEngineClient");
    let mut events = client
        .subscribe_events()
        .await
        .expect("subscribe")
        .expect("event receiver");

    let main = client.ensure_main_thread().await.expect("ensure main");
    let term = client
        .create_terminal(
            Some(&main.thread_id),
            Some("Perf Term"),
            Some(&temp.path().to_string_lossy()),
            24,
            80,
        )
        .await
        .expect("create_terminal");

    // Multiple pty_write calls reuse the persistent `pty_write_io` socket.
    client
        .pty_write(&term.thread_id, b"printf '\\nPERSIST_1\\n'\n".to_vec())
        .await
        .expect("pty_write 1");
    client
        .pty_write(&term.thread_id, b"printf '\\nPERSIST_2\\n'\n".to_vec())
        .await
        .expect("pty_write 2");

    let mut saw_persist_2 = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(EngineStreamEvent::PtyScreenUpdated {
            thread_id,
            snapshot,
        })) = timeout(Duration::from_millis(200), events.recv()).await
        {
            if thread_id == term.thread_id
                && snapshot
                    .plain_text()
                    .lines()
                    .any(|l| l.trim() == "PERSIST_2")
            {
                let compact_json = serde_json::to_string(&snapshot).expect("serialize");
                assert!(
                    compact_json.len() < 20_000,
                    "live 24x80 PtyScreenUpdated should serialize compactly, got {} bytes",
                    compact_json.len()
                );
                saw_persist_2 = true;
                break;
            }
        }
    }
    assert!(saw_persist_2, "expected PERSIST_2 via PtyScreenUpdated");

    // Shut down daemon 1 while `client.pty_write_io` holds the old socket.
    server_1.abort();
    let _ = server_1.await;
    engine_1.shutdown().await;
    let _ = std::fs::remove_file(&socket_path);

    let sock_2 = socket_path.clone();
    let db_2 = db_path.clone();
    let server_2 = tokio::spawn(async move {
        let _ = run_daemon_with_socket_and_db(sock_2, db_2).await;
    });
    wait_for_socket_ready(&socket_path).await;

    // `pty_write` must auto-reconnect once on EOF/broken pipe and respawn PTY cleanly.
    client
        .pty_write(&term.thread_id, b"printf '\\nRECONNECT_OK\\n'\n".to_vec())
        .await
        .expect("pty_write must recover after daemon restart");

    let mut saw_reconnect = false;
    for _ in 0..150 {
        let snap = client
            .pty_snapshot(&term.thread_id, 24, 80)
            .await
            .expect("pty_snapshot after restart");
        if snap
            .plain_text()
            .lines()
            .any(|l| l.trim() == "RECONNECT_OK")
        {
            saw_reconnect = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_reconnect, "expected RECONNECT_OK after daemon restart");

    server_2.abort();
    let _ = server_2.await;
}

#[test]
fn test_pty_cell_wire_payload_reduction_ratio() {
    let mut cells = vec![vec![PtyCell::default(); 80]; 24];
    cells[0][0] = PtyCell {
        contents: "a".to_string(),
        fg: PtyColor::Indexed(7),
        ..PtyCell::default()
    };
    let snap = PtyScreenSnapshot {
        rows: 24,
        cols: 80,
        cells,
        ..PtyScreenSnapshot::default()
    };
    let json = serde_json::to_string(&snap).expect("serialize");
    // 24*80 = 1920 cells: compact `{}` is ~2 bytes each (~4KB total vs ~230KB legacy).
    assert!(
        json.len() < 8_192,
        "expected compact 24x80 snapshot < 8KB, got {} bytes",
        json.len()
    );
    let roundtrip: PtyScreenSnapshot = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(roundtrip, snap);
}
