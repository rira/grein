use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const READER_JOIN_TIMEOUT: Duration = Duration::from_millis(500);

pub(super) struct ReaderStopGuard {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<io::Result<()>>>,
}

impl ReaderStopGuard {
    pub(super) fn new(stop: Arc<AtomicBool>, handle: JoinHandle<io::Result<()>>) -> Self {
        Self {
            stop,
            handle: Some(handle),
        }
    }

    pub(super) async fn finish(mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::Release);
        let Some(handle) = self.handle.take() else {
            return Ok(());
        };
        let join_res = match tokio::time::timeout(
            READER_JOIN_TIMEOUT,
            tokio::task::spawn_blocking(move || handle.join()),
        )
        .await
        {
            Ok(res) => {
                res.map_err(|err| io::Error::other(format!("key reader join task failed: {err}")))?
            }
            Err(_) => {
                tracing::warn!(
                    timeout_ms = READER_JOIN_TIMEOUT.as_millis(),
                    "timed out waiting for terminal key reader thread to exit"
                );
                return Ok(());
            }
        };
        match join_res {
            Ok(Ok(())) => Ok(()),
            Ok(Err(reader_err)) => Err(reader_err),
            Err(_) => Err(io::Error::other("terminal key reader thread panicked")),
        }
    }
}

impl Drop for ReaderStopGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
