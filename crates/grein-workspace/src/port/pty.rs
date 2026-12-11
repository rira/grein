use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_core::port::dto::PtyScreenSnapshot;

/// Outbound handle to a running interactive PTY terminal session.
pub trait TerminalPtyHandle: Send + Sync {
    fn write_bytes(&self, bytes: &[u8]) -> io::Result<()>;

    fn try_write_bytes(&self, _bytes: &[u8]) -> io::Result<usize> {
        Err(io::Error::from(io::ErrorKind::WouldBlock))
    }

    fn resize(&self, rows: u16, cols: u16) -> io::Result<()>;

    fn scroll(&self, delta: isize) -> usize;

    fn set_scrollback(&self, offset: usize) -> usize;

    fn snapshot(&self) -> PtyScreenSnapshot;

    fn restart_in_cwd(&self, cwd: &Path) -> io::Result<Arc<dyn TerminalPtyHandle>>;

    fn is_exited(&self) -> bool;

    fn child_pid(&self) -> u32;

    fn live_cwd(&self) -> Option<PathBuf>;

    fn poll_os_cwd(&self) -> Option<String>;

    fn terminal_title(&self) -> Option<String>;
}

/// Outbound factory port for spawning interactive PTY sessions.
pub trait PtySpawnerPort: Send + Sync {
    fn spawn_with_env(
        &self,
        cwd: &Path,
        rows: u16,
        cols: u16,
        shell: Option<&str>,
        extra_env: &[(&str, &str)],
        on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Arc<dyn TerminalPtyHandle>>;
}
