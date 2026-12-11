use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_core::port::dto::PtyScreenSnapshot;

use crate::port::{PtySpawnerPort, TerminalPtyHandle};
use crate::pty_session::InteractivePtySession;

impl TerminalPtyHandle for InteractivePtySession {
    fn write_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        InteractivePtySession::write_bytes(self, bytes)
    }

    fn try_write_bytes(&self, bytes: &[u8]) -> io::Result<usize> {
        InteractivePtySession::try_write_bytes(self, bytes)
    }

    fn resize(&self, rows: u16, cols: u16) -> io::Result<()> {
        InteractivePtySession::resize(self, rows, cols)
    }

    fn scroll(&self, delta: isize) -> usize {
        InteractivePtySession::scroll_by(self, delta)
    }

    fn set_scrollback(&self, offset: usize) -> usize {
        InteractivePtySession::set_scrollback(self, offset)
    }

    fn snapshot(&self) -> PtyScreenSnapshot {
        InteractivePtySession::snapshot(self)
    }

    fn restart_in_cwd(&self, cwd: &Path) -> io::Result<Arc<dyn TerminalPtyHandle>> {
        InteractivePtySession::restart_in_cwd(self, cwd)
            .map(|session| Arc::new(session) as Arc<dyn TerminalPtyHandle>)
    }

    fn is_exited(&self) -> bool {
        InteractivePtySession::is_exited(self)
    }

    fn child_pid(&self) -> u32 {
        InteractivePtySession::child_pid(self)
    }

    fn live_cwd(&self) -> Option<PathBuf> {
        InteractivePtySession::live_cwd(self)
    }

    fn poll_os_cwd(&self) -> Option<String> {
        InteractivePtySession::poll_os_cwd(self)
    }

    fn terminal_title(&self) -> Option<String> {
        InteractivePtySession::terminal_title(self)
    }
}

/// Unix PTY implementation of [`PtySpawnerPort`] backed by [`InteractivePtySession`].
#[derive(Debug, Default, Clone, Copy)]
pub struct UnixPtySpawner;

impl UnixPtySpawner {
    pub fn new() -> Self {
        Self
    }
}

impl PtySpawnerPort for UnixPtySpawner {
    fn spawn_with_env(
        &self,
        cwd: &Path,
        rows: u16,
        cols: u16,
        shell: Option<&str>,
        extra_env: &[(&str, &str)],
        on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Arc<dyn TerminalPtyHandle>> {
        let session =
            InteractivePtySession::spawn_with_env(cwd, rows, cols, shell, extra_env, on_update)?;
        Ok(Arc::new(session))
    }
}
